#[path = "../../../Vantaloom-ui/sdk/rust/diagnostics.rs"]
mod diagnostics;
mod http_server;
mod parse;
mod prompt;
mod proto;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::http_server::{decode_req, encode_resp, serve_loopback, ConnectError, PluginEnv, RawRequest, RawResponse};
use crate::parse::{parse_answer, ToolCall, Verdict};
use crate::prompt::{
    build_prompt, cancel_result_text, retry_prompt, why_text, PromptInput, MAX_OUTPUT_BYTES,
    MAX_ROUNDS, MIN_ROUND_TIMEOUT_MS,
};
use crate::proto::{
    ReflectRequest, ReflectResponse, VERDICT_CANCEL, VERDICT_CONFIRM, VERDICT_STOPPED,
    VERDICT_UNDECIDED,
};

const PHASE_REFLECTING: &str = "reflecting";
const PHASE_REFLECTED: &str = "reflected";
const PHASE_CANCELLED: &str = "reflection-cancelled";
const NO_CONTEXT_FAILURE: &str = "这次调用没有可用的对话上下文";

#[derive(Clone, Debug, Default)]
pub struct AskReply {
    pub reply_text: String,
    pub tool_calls: Vec<ToolCall>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub unsupported_reason: String,
    pub error: String,
    pub stopped: bool,
}

pub trait AgentsClient: Send + Sync {
    fn ask_pending_call_reflection(
        &self,
        conversation_id: &str,
        tool_call_id: &str,
        question: &str,
        question_verdict_tool: &str,
        timeout_ms: u32,
        max_output_bytes: u32,
    ) -> Result<AskReply, String>;

    fn mark_tool_call_phase(&self, conversation_id: &str, tool_call_id: &str, phase: &str);
}

struct HttpAcpHostClient {
    env: PluginEnv,
    agent: ureq::Agent,
}

impl HttpAcpHostClient {
    fn new(env: PluginEnv) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .build();
        Self { env, agent }
    }

    fn post_acp(
        &self,
        path: &str,
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, String> {
        if self.env.kernel_url.is_empty() {
            return Err("Kernel URL 不可用".to_string());
        }
        let url = format!("{}{}", self.env.kernel_url, path);
        let resp = self
            .agent
            .post(&url)
            .timeout(timeout)
            .set("Content-Type", "application/json")
            .set("X-Vantaloom-Internal-Token", &self.env.internal_token)
            .set("X-Vantaloom-Caller-Plugin", &self.env.plugin_id)
            .set("X-Vantaloom-Capability", "acp-host")
            .send_json(body.clone());
        match resp {
            Ok(r) => r
                .into_json::<serde_json::Value>()
                .map_err(|e| format!("解析 acp-host 响应失败：{e}")),
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                Err(format!("acp-host 返回 HTTP {code}：{text}"))
            }
            Err(e) => Err(format!("请求 acp-host 失败：{e}")),
        }
    }
}

fn json_u64(v: &serde_json::Value, key: &str) -> u64 {
    match v.get(key) {
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

impl AgentsClient for HttpAcpHostClient {
    fn ask_pending_call_reflection(
        &self,
        conversation_id: &str,
        tool_call_id: &str,
        question: &str,
        question_verdict_tool: &str,
        timeout_ms: u32,
        max_output_bytes: u32,
    ) -> Result<AskReply, String> {
        let body = serde_json::json!({
            "conversationId": conversation_id,
            "toolCallId": tool_call_id,
            "question": question,
            "questionVerdictTool": question_verdict_tool,
            "timeoutMs": timeout_ms,
            "maxOutputBytes": max_output_bytes,
        });
        let timeout = Duration::from_millis(timeout_ms as u64 + 5_000);
        let v = self.post_acp(
            "/vantaloom.plugins.acp_host.v1.AcpHostService/AskPendingCallReflection",
            &body,
            timeout,
        )?;
        let calls = v
            .get("toolCalls")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|c| ToolCall {
                        name: c.get("name").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                        arguments: c
                            .get("argumentsJson")
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(AskReply {
            reply_text: v.get("replyText").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            tool_calls: calls,
            input_tokens: json_u64(&v, "inputTokens"),
            output_tokens: json_u64(&v, "outputTokens"),
            unsupported_reason: v
                .get("unsupportedReason")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string(),
            error: v.get("error").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            stopped: v.get("stopped").and_then(|b| b.as_bool()).unwrap_or(false),
        })
    }

    fn mark_tool_call_phase(&self, conversation_id: &str, tool_call_id: &str, phase: &str) {
        let body = serde_json::json!({
            "conversationId": conversation_id,
            "toolCallId": tool_call_id,
            "phase": phase,
        });
        if self.post_acp(
            "/vantaloom.plugins.acp_host.v1.AcpHostService/MarkToolCallPhase",
            &body,
            Duration::from_secs(3),
        ).is_err() {
            diagnostics::report("reflection.phase", "unavailable", "unknown");
        }
    }
}

pub struct DangerReflectionApp {
    agents: Option<Arc<dyn AgentsClient>>,
}

impl DangerReflectionApp {
    pub fn new(agents: Option<Arc<dyn AgentsClient>>) -> Self {
        Self { agents }
    }

    pub fn reflect(&self, msg: ReflectRequest) -> Result<ReflectResponse, ConnectError> {
        if msg.conversation_id.trim().is_empty() {
            return Err(ConnectError::invalid_argument(
                "conversation_id is required",
            ));
        }
        let started = Instant::now();
        let mut out = ReflectResponse {
            verdict: VERDICT_UNDECIDED,
            ..Default::default()
        };
        let Some(agents) = &self.agents else {
            out.failure = NO_CONTEXT_FAILURE.to_string();
            out.unsupported_reason = "acp-host is unavailable".to_string();
            return Ok(out);
        };
        if msg.tool_call_id.trim().is_empty() {
            out.failure = NO_CONTEXT_FAILURE.to_string();
            out.unsupported_reason = "智能体没有报告这条调用，认不出要反思的是哪一条".to_string();
            return Ok(out);
        }

        let mut scores = HashMap::with_capacity(msg.scores.len());
        for sc in &msg.scores {
            scores.insert(sc.domain.clone(), sc.probability);
        }
        let input = PromptInput {
            tool_name: msg.tool_name.clone(),
            arguments: msg.arguments_json.clone(),
            command: msg.command.clone(),
            why: why_text(&msg.why),
            scores,
            risk_threshold: msg.risk_threshold,
            reason: msg.classification_reason.clone(),
            risk_factors: msg.risk_factors.clone(),
            preview: msg.preview.clone(),
        };
        let prompt = build_prompt(&input, false);
        let prompt_verdict_tool = build_prompt(&input, true);
        let round_timeout_ms = msg.round_timeout_ms.max(MIN_ROUND_TIMEOUT_MS);

        agents.mark_tool_call_phase(&msg.conversation_id, &msg.tool_call_id, PHASE_REFLECTING);

        let mut tail = prompt.clone();
        let mut tail_verdict_tool = prompt_verdict_tool.clone();

        for round in 1..=MAX_ROUNDS {
            out.rounds = round;
            match agents.ask_pending_call_reflection(
                &msg.conversation_id,
                &msg.tool_call_id,
                &tail,
                &tail_verdict_tool,
                round_timeout_ms,
                MAX_OUTPUT_BYTES,
            ) {
                Err(e) => {
                    out.failure = format!("反思调用失败：{e}");
                    break;
                }
                Ok(r) => {
                    if r.stopped {
                        out.verdict = VERDICT_STOPPED;
                        out.failure = "运行被停止".to_string();
                        break;
                    }
                    out.input_tokens += r.input_tokens;
                    out.output_tokens += r.output_tokens;
                    let unsup = r.unsupported_reason.trim();
                    if !unsup.is_empty() {
                        out.unsupported_reason = unsup.to_string();
                        out.failure = NO_CONTEXT_FAILURE.to_string();
                        break;
                    }
                    let (verdict, reason, problem) = parse_answer(&r.reply_text, &r.tool_calls);
                    if problem.is_empty() {
                        out.reason = reason.clone();
                        out.failure.clear();
                        if verdict == Verdict::Confirm {
                            out.verdict = VERDICT_CONFIRM;
                        } else {
                            out.verdict = VERDICT_CANCEL;
                            out.cancel_result_text = cancel_result_text(&reason);
                        }
                        break;
                    }
                    let err_txt = r.error.trim();
                    if !err_txt.is_empty() {
                        out.failure = format!("反思调用失败：{err_txt}");
                        break;
                    }
                    out.failure = format!("反思没有给出有效的裁决（{problem}）");
                    tail = retry_prompt(&prompt, problem, &r.reply_text, false);
                    tail_verdict_tool =
                        retry_prompt(&prompt_verdict_tool, problem, &r.reply_text, true);
                }
            }
        }

        if out.verdict != VERDICT_STOPPED {
            let final_phase = match out.verdict {
                VERDICT_CONFIRM => PHASE_REFLECTED,
                VERDICT_CANCEL => PHASE_CANCELLED,
                _ => "",
            };
            agents.mark_tool_call_phase(&msg.conversation_id, &msg.tool_call_id, final_phase);
        }

        out.elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        Ok(out)
    }

    pub fn handle(&self, req: &RawRequest) -> RawResponse {
        match req.path.as_str() {
            "/vantaloom.plugins.danger_reflection.v1.DangerReflectionService/Reflect" => {
                let parsed: ReflectRequest = match decode_req(req) {
                    Ok(r) => r,
                    Err(e) => return e.into_response(),
                };
                match self.reflect(parsed) {
                    Ok(resp) => {
                        if resp.verdict != VERDICT_STOPPED && !resp.failure.is_empty() {
                            if resp.unsupported_reason.is_empty() {
                                diagnostics::report("reflection.ask", "unavailable", "unknown");
                            } else {
                                diagnostics::report("reflection.context", "failed_precondition", "dependency");
                            }
                        }
                        encode_resp(req.codec, &resp)
                    }
                    Err(e) => e.into_response(),
                }
            }
            _ => ConnectError::not_found(format!("unknown procedure: {}", req.path))
                .into_response(),
        }
    }
}

fn main() {
    let env = Arc::new(PluginEnv::from_process("builtin.danger-reflection"));
    diagnostics::start(&env.kernel_url, &env.plugin_id, &env.internal_token);
    let agents: Option<Arc<dyn AgentsClient>> = if env.kernel_url.is_empty() {
        None
    } else {
        Some(Arc::new(HttpAcpHostClient::new((*env).clone())))
    };
    let app = Arc::new(DangerReflectionApp::new(agents));
    if let Err(e) = serve_loopback(env, move |req| app.handle(req)) {
        eprintln!("[danger-reflection] fatal: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeAgents {
        replies: Mutex<Vec<AskReply>>,
        phases: Mutex<Vec<String>>,
    }

    impl FakeAgents {
        fn new(replies: Vec<AskReply>) -> Self {
            Self {
                replies: Mutex::new(replies),
                phases: Mutex::new(Vec::new()),
            }
        }
    }

    impl AgentsClient for FakeAgents {
        fn ask_pending_call_reflection(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: u32,
            _: u32,
        ) -> Result<AskReply, String> {
            let mut q = self.replies.lock().unwrap();
            if q.is_empty() {
                return Err("no reply".to_string());
            }
            Ok(q.remove(0))
        }

        fn mark_tool_call_phase(&self, _: &str, _: &str, phase: &str) {
            self.phases.lock().unwrap().push(phase.to_string());
        }
    }

    #[test]
    fn parses_confirm_and_cancel_tags_and_detects_contradiction() {
        let (v, r, p) = parse_answer(
            r#"<DangerDecision>{"action":"confirm","reflection":"用户明确要求清理"}</DangerDecision>"#,
            &[],
        );
        assert_eq!(v, Verdict::Confirm);
        assert_eq!(r, "用户明确要求清理");
        assert!(p.is_empty());

        let (v2, _, p2) = parse_answer(
            r#"<DangerDecision>{"action":"confirm"}</DangerDecision><DangerDecision>{"action":"cancel"}</DangerDecision>"#,
            &[],
        );
        assert_eq!(v2, Verdict::Undecided);
        assert_eq!(p2, parse::PROBLEM_CONTRADICTS);
    }

    #[test]
    fn retries_once_then_cancels_and_marks_phases() {
        let fake = Arc::new(FakeAgents::new(vec![
            AskReply {
                reply_text: "让我再想想".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            },
            AskReply {
                reply_text: r#"<dangerdecision>{"action":"cancel","reason":"路径写错"}</dangerdecision>"#
                    .to_string(),
                input_tokens: 20,
                output_tokens: 8,
                ..Default::default()
            },
        ]));
        let app = DangerReflectionApp::new(Some(fake.clone()));
        let resp = app
            .reflect(ReflectRequest {
                conversation_id: "c1".to_string(),
                tool_call_id: "t1".to_string(),
                tool_name: "vantaloom_exec".to_string(),
                command: "rm -rf /tmp/x".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(resp.verdict, VERDICT_CANCEL);
        assert_eq!(resp.rounds, 2);
        assert_eq!(resp.reason, "路径写错");
        assert_eq!(resp.input_tokens, 30);
        assert_eq!(resp.output_tokens, 13);
        assert!(resp.cancel_result_text.contains("[REJECTED] 危险反思"));
        assert_eq!(
            *fake.phases.lock().unwrap(),
            vec!["reflecting".to_string(), "reflection-cancelled".to_string()]
        );
    }

    #[test]
    fn verdict_tool_call_and_stopped_work() {
        let fake = Arc::new(FakeAgents::new(vec![AskReply {
            tool_calls: vec![ToolCall {
                name: "danger_decision".to_string(),
                arguments: r#"{"action":"confirm","reflection":"安全检查"}"#.to_string(),
            }],
            ..Default::default()
        }]));
        let app = DangerReflectionApp::new(Some(fake));
        let resp = app
            .reflect(ReflectRequest {
                conversation_id: "c1".to_string(),
                tool_call_id: "t1".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(resp.verdict, VERDICT_CONFIRM);
        assert_eq!(resp.reason, "安全检查");
    }

    #[test]
    fn a_call_without_its_id_says_why_nobody_was_asked() {
        let fake = Arc::new(FakeAgents::new(vec![]));
        let app = DangerReflectionApp::new(Some(fake.clone()));
        let resp = app
            .reflect(ReflectRequest {
                conversation_id: "c1".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(resp.verdict, VERDICT_UNDECIDED);
        assert!(resp.unsupported_reason.contains("没有报告这条调用"));
        assert!(fake.phases.lock().unwrap().is_empty());
    }
}
