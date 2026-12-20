use serde::{Deserialize, Deserializer, Serialize, Serializer};

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}
fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn serialize_verdict<S: Serializer>(v: &i32, s: S) -> Result<S::Ok, S::Error> {
    let name = match *v {
        1 => "REFLECT_VERDICT_CONFIRM",
        2 => "REFLECT_VERDICT_CANCEL",
        3 => "REFLECT_VERDICT_UNDECIDED",
        4 => "REFLECT_VERDICT_STOPPED",
        _ => "REFLECT_VERDICT_UNSPECIFIED",
    };
    s.serialize_str(name)
}

fn deserialize_verdict<'de, D: Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Number(n) => Ok(n.as_i64().unwrap_or(0) as i32),
        serde_json::Value::String(s) => Ok(match s.as_str() {
            "REFLECT_VERDICT_CONFIRM" | "CONFIRM" => 1,
            "REFLECT_VERDICT_CANCEL" | "CANCEL" => 2,
            "REFLECT_VERDICT_UNDECIDED" | "UNDECIDED" => 3,
            "REFLECT_VERDICT_STOPPED" | "STOPPED" => 4,
            _ => 0,
        }),
        _ => Ok(0),
    }
}

fn serialize_u64_protojson<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

fn deserialize_u64_protojson<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Number(n) => Ok(n.as_u64().unwrap_or(0)),
        serde_json::Value::String(s) => Ok(s.parse::<u64>().unwrap_or(0)),
        _ => Ok(0),
    }
}

pub const VERDICT_CONFIRM: i32 = 1;
pub const VERDICT_CANCEL: i32 = 2;
pub const VERDICT_UNDECIDED: i32 = 3;
pub const VERDICT_STOPPED: i32 = 4;

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeTarget {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub node_id: String,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReflectDomainScore {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub domain: String,
    #[prost(double, tag = "2")]
    pub probability: f64,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReflectRequest {
    #[prost(message, optional, tag = "1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<NodeTarget>,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub conversation_id: String,
    #[prost(string, tag = "3")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool_call_id: String,
    #[prost(string, tag = "4")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool_name: String,
    #[prost(string, tag = "5")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub arguments_json: String,
    #[prost(string, tag = "6")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[prost(string, tag = "7")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[prost(message, repeated, tag = "8")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scores: Vec<ReflectDomainScore>,
    #[prost(double, tag = "9")]
    pub risk_threshold: f64,
    #[prost(string, tag = "10")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub classification_reason: String,
    #[prost(string, repeated, tag = "11")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub risk_factors: Vec<String>,
    #[prost(string, tag = "12")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preview: String,
    #[prost(uint32, tag = "13")]
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub round_timeout_ms: u32,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReflectResponse {
    #[prost(int32, tag = "1")]
    #[serde(
        skip_serializing_if = "is_zero_i32",
        serialize_with = "serialize_verdict",
        deserialize_with = "deserialize_verdict"
    )]
    pub verdict: i32,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[prost(string, tag = "3")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub failure: String,
    #[prost(uint32, tag = "4")]
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub rounds: u32,
    #[prost(uint32, tag = "5")]
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub elapsed_ms: u32,
    #[prost(string, tag = "6")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unsupported_reason: String,
    #[prost(uint64, tag = "7")]
    #[serde(
        skip_serializing_if = "is_zero_u64",
        serialize_with = "serialize_u64_protojson",
        deserialize_with = "deserialize_u64_protojson"
    )]
    pub input_tokens: u64,
    #[prost(uint64, tag = "8")]
    #[serde(
        skip_serializing_if = "is_zero_u64",
        serialize_with = "serialize_u64_protojson",
        deserialize_with = "deserialize_u64_protojson"
    )]
    pub output_tokens: u64,
    #[prost(string, tag = "9")]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cancel_result_text: String,
}
