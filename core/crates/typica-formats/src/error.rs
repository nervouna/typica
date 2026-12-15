use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FormatError {
    #[error("invalid markdown edit: {0}")]
    InvalidMarkdownEdit(String),
    #[error("invalid json: {0}")]
    InvalidJson(String),
    #[error("invalid jsonpath: {0}")]
    JsonPathSyntax(String),
    #[error("json patch error: {0}")]
    JsonPatch(String),
    #[error("invalid jsonl at line {line}: {message}")]
    InvalidJsonl { line: usize, message: String },
    #[error("invalid query: {0}")]
    InvalidQuery(String),
    #[error("invalid xml: {0}")]
    InvalidXml(String),
    #[error("invalid xpath: {0}")]
    InvalidXPath(String),
    #[error("io error: {0}")]
    Io(String),
}

impl From<std::io::Error> for FormatError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}
