use thiserror::Error;

#[derive(Debug, Error)]
pub enum ZaloApiError {
    #[error("zalo api error: {0}")]
    Message(String),
    #[error("zalo api error {code}: {message}")]
    Coded { message: String, code: i64 },
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("missing param: {0}")]
    MissingParam(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Url(#[from] url::ParseError),
    #[error(transparent)]
    Http(reqwest::Error),
}

/// Bỏ URL khỏi lỗi HTTP: query chứa tham số đăng nhập/phiên, không được hiện lên UI hay log.
impl From<reqwest::Error> for ZaloApiError {
    fn from(e: reqwest::Error) -> Self {
        Self::Http(e.without_url())
    }
}

/// Login responses can include credentials even on failure. Never format the
/// response, its keys or a server-supplied error message for logs or the UI.
pub(crate) fn auth_status(response: &serde_json::Value) -> String {
    match response
        .get("error_code")
        .and_then(serde_json::Value::as_i64)
    {
        Some(code) => format!("error_code={code}"),
        None => "missing numeric error code".into(),
    }
}

pub(crate) fn auth_error(operation: &'static str, response: &serde_json::Value) -> ZaloApiError {
    ZaloApiError::Message(format!("{operation}: {}", auth_status(response)))
}

pub type Result<T> = std::result::Result<T, ZaloApiError>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auth_errors_never_include_server_messages_or_session_fields() {
        let response = json!({
            "error_code": 102,
            "error_message": "private-name",
            "data": {"token":"private-token", "uid":123456789},
            "private-key": true
        });
        let err = auth_error("login", &response);
        assert_eq!(err.to_string(), "zalo api error: login: error_code=102");
        assert!(!format!("{err:?}").contains("private"));
        for bad in [
            json!({"error_code":"private"}),
            json!({"error_code":{}}),
            json!(null),
        ] {
            assert_eq!(auth_status(&bad), "missing numeric error code");
        }
    }
}
