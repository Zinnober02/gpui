//! JavaScript 侧的失败：读自异常对象，或由调用本身抛出的那条消息。

use std::fmt;

use crate::ohos::types::PlatformError;

/// 一次 JavaScript 调用的失败。`code` 是 BusinessError 那一档错误码。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsError {
    pub name: String,
    pub message: String,
    pub code: Option<u32>,
}

impl JsError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            name: "Error".to_string(),
            message: message.into(),
            code: None,
        }
    }

    /// 一次调用的失败换成平台失败：有平台码时按码分类，没有就是 Failed。
    pub fn into_platform(self, what: &str) -> PlatformError {
        match self.code {
            Some(code) => match i32::try_from(code) {
                Ok(code) => PlatformError::from_platform_code(what, code, &self.message),
                Err(_) => PlatformError::Failed {
                    code: 0,
                    message: format!(
                        "{what}: {} (code {code} does not fit in i32)",
                        self.message
                    ),
                },
            },
            None => PlatformError::Failed {
                code: 0,
                message: format!("{what}: {}", self.message),
            },
        }
    }
}

impl fmt::Display for JsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(formatter, "{}: {} (code {code})", self.name, self.message),
            None => write!(formatter, "{}: {}", self.name, self.message),
        }
    }
}
