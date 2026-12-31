fn main() {
    #[cfg(windows)]
    dim_agent_capabilities::host_platform::maybe_run_windows_sandbox_helper();
    std::process::exit(1);
}
