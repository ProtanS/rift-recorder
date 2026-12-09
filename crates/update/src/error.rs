use std::fmt;

/// One error type: a human sentence (it goes to update.json "error" and the log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error(e.to_string())
    }
}

pub(crate) fn err<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error(msg.into()))
}

/// Attach what we were doing to an io error: "copy rift-recorder.exe: Access is denied. (os error 5)".
pub(crate) trait Ctx<T> {
    fn ctx(self, what: impl fmt::Display) -> Result<T, Error>;
}
impl<T> Ctx<T> for Result<T, std::io::Error> {
    fn ctx(self, what: impl fmt::Display) -> Result<T, Error> {
        self.map_err(|e| Error(format!("{what}: {e}")))
    }
}
