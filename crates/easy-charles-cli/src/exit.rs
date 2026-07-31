use crate::client::ClientError;

#[derive(Debug, Clone, Copy)]
pub enum ExitCode {
    #[allow(dead_code)] // success path uses std::process::ExitCode::SUCCESS directly.
    Ok = 0,
    Usage = 1,
    Unreachable = 2,
    DaemonError = 3,
    NotFound = 4,
}

impl ExitCode {
    pub fn into_raw(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<serde_json::Error> for CliError {
    fn from(error: serde_json::Error) -> Self {
        Self::Other(error.into())
    }
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        Self::Other(error.into())
    }
}

impl CliError {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            CliError::Client(ClientError::Unreachable { .. }) => ExitCode::Unreachable,
            CliError::Client(ClientError::NotFound { .. }) => ExitCode::NotFound,
            CliError::Client(ClientError::HttpStatus { .. }) => ExitCode::DaemonError,
            CliError::Client(ClientError::Other(_)) | CliError::Other(_) => ExitCode::Usage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_maps_to_2() {
        let err: CliError = ClientError::Unreachable {
            server: "127.0.0.1:1".into(),
            source: anyhow::anyhow!("nope"),
        }
        .into();
        assert_eq!(err.exit_code().into_raw(), 2);
    }

    #[test]
    fn http_500_maps_to_3() {
        let err: CliError = ClientError::HttpStatus {
            status: 500,
            body: "boom".into(),
        }
        .into();
        assert_eq!(err.exit_code().into_raw(), 3);
    }

    #[test]
    fn not_found_maps_to_4() {
        let err: CliError = ClientError::NotFound {
            path: "/__easy_charles_api/sessions/abc".into(),
        }
        .into();
        assert_eq!(err.exit_code().into_raw(), 4);
    }
}
