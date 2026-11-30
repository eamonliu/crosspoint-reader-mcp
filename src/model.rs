use serde_json::{Value, json};
use std::{env, fmt};
use tokio_util::sync::CancellationToken;

pub type Result<T = Value> = std::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error {
    pub state: &'static str,
    pub code: String,
    pub message: String,
}
impl Error {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            state: "failed",
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn unknown(code: &str, message: &str) -> Self {
        Self {
            state: "unknown",
            ..Self::new(code, message)
        }
    }
    pub fn cancelled() -> Self {
        Self {
            state: "cancelled",
            ..Self::new("ABORTED", "The request was cancelled")
        }
    }
    pub fn result(&self) -> Value {
        json!({"state":self.state,"code":self.code,"message":self.message})
    }
    pub fn annotate(&self, mut result: Value) -> Value {
        for (key, value) in self.result().as_object().unwrap() {
            result[key] = value.clone();
        }
        result
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Error {}

pub fn config(key: &str) -> Option<String> {
    env::var(format!("CROSSPIONT_{key}"))
        .ok()
        .or_else(|| env::var(format!("CPLINK_{key}")).ok())
}

pub fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::cancelled())
    } else {
        Ok(())
    }
}

pub async fn cancellable<T>(
    cancel: &CancellationToken,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! { biased; _ = cancel.cancelled() => Err(Error::cancelled()), value = future => value }
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
pub fn flag(value: &Value, key: &str, default: bool) -> bool {
    value[key].as_bool().unwrap_or(default)
}
