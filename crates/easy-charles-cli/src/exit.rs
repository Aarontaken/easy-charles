pub enum ExitCode {
    #[allow(dead_code)]
    Ok,
    Generic,
}

impl ExitCode {
    pub fn into_raw(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Generic => 1,
        }
    }
}
