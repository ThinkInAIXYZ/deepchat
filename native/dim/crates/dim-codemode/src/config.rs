pub const MAX_RUNTIME_MS: u64 = 365 * 24 * 60 * 60 * 1000;
pub const MAX_CONCURRENCY_PERMITS: usize = tokio::sync::Semaphore::MAX_PERMITS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeModeConfig {
    pub max_code_bytes: usize,
    pub max_runtime_ms: u64,
    pub max_calls: u64,
    pub max_parallel_calls: usize,
    pub max_memory_bytes: usize,
    pub max_total_memory_bytes: usize,
    pub max_programs: usize,
    pub max_programs_per_session: usize,
    pub max_output_bytes: usize,
    pub max_single_result_bytes: usize,
    pub max_discovery_page_tools: usize,
    pub max_discovery_page_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodeModeConfigError {
    #[error("{field} must be greater than 0")]
    ZeroLimit { field: &'static str },
    #[error("{field} ({value}) must not exceed {max}")]
    LimitExceedsMax {
        field: &'static str,
        value: u64,
        max: u64,
    },
    #[error(
        "max_programs_per_session ({max_programs_per_session}) must not exceed max_programs ({max_programs})"
    )]
    ProgramsPerSessionExceedsMax {
        max_programs_per_session: usize,
        max_programs: usize,
    },
    #[error(
        "max_memory_bytes ({max_memory_bytes}) must not exceed max_total_memory_bytes ({max_total_memory_bytes})"
    )]
    MemoryPerProgramExceedsTotal {
        max_memory_bytes: usize,
        max_total_memory_bytes: usize,
    },
}

impl CodeModeConfig {
    pub fn validate(&self) -> Result<(), CodeModeConfigError> {
        if self.max_code_bytes == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_code_bytes",
            });
        }
        if self.max_runtime_ms == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_runtime_ms",
            });
        }
        if self.max_calls == 0 {
            return Err(CodeModeConfigError::ZeroLimit { field: "max_calls" });
        }
        if self.max_parallel_calls == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_parallel_calls",
            });
        }
        if self.max_memory_bytes == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_memory_bytes",
            });
        }
        if self.max_total_memory_bytes == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_total_memory_bytes",
            });
        }
        if self.max_programs == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_programs",
            });
        }
        if self.max_programs_per_session == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_programs_per_session",
            });
        }
        if self.max_output_bytes == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_output_bytes",
            });
        }
        if self.max_single_result_bytes == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_single_result_bytes",
            });
        }
        if self.max_discovery_page_tools == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_discovery_page_tools",
            });
        }
        if self.max_discovery_page_bytes == 0 {
            return Err(CodeModeConfigError::ZeroLimit {
                field: "max_discovery_page_bytes",
            });
        }
        if self.max_runtime_ms > MAX_RUNTIME_MS {
            return Err(CodeModeConfigError::LimitExceedsMax {
                field: "max_runtime_ms",
                value: self.max_runtime_ms,
                max: MAX_RUNTIME_MS,
            });
        }
        if self.max_parallel_calls > MAX_CONCURRENCY_PERMITS {
            return Err(CodeModeConfigError::LimitExceedsMax {
                field: "max_parallel_calls",
                value: self.max_parallel_calls as u64,
                max: MAX_CONCURRENCY_PERMITS as u64,
            });
        }
        if self.max_programs > MAX_CONCURRENCY_PERMITS {
            return Err(CodeModeConfigError::LimitExceedsMax {
                field: "max_programs",
                value: self.max_programs as u64,
                max: MAX_CONCURRENCY_PERMITS as u64,
            });
        }
        if self.max_programs_per_session > MAX_CONCURRENCY_PERMITS {
            return Err(CodeModeConfigError::LimitExceedsMax {
                field: "max_programs_per_session",
                value: self.max_programs_per_session as u64,
                max: MAX_CONCURRENCY_PERMITS as u64,
            });
        }
        if self.max_programs_per_session > self.max_programs {
            return Err(CodeModeConfigError::ProgramsPerSessionExceedsMax {
                max_programs_per_session: self.max_programs_per_session,
                max_programs: self.max_programs,
            });
        }
        if self.max_memory_bytes > self.max_total_memory_bytes {
            return Err(CodeModeConfigError::MemoryPerProgramExceedsTotal {
                max_memory_bytes: self.max_memory_bytes,
                max_total_memory_bytes: self.max_total_memory_bytes,
            });
        }
        Ok(())
    }
}

impl Default for CodeModeConfig {
    fn default() -> Self {
        Self {
            max_code_bytes: 256 * 1024,
            max_runtime_ms: 600_000,
            max_calls: 4096,
            max_parallel_calls: 16,
            max_memory_bytes: 1024 * 1024 * 1024,
            max_total_memory_bytes: 2 * 1024 * 1024 * 1024,
            max_programs: 16,
            max_programs_per_session: 2,
            max_output_bytes: 16 * 1024 * 1024,
            max_single_result_bytes: 4 * 1024 * 1024,
            max_discovery_page_tools: 50,
            max_discovery_page_bytes: 48 * 1024,
        }
    }
}
