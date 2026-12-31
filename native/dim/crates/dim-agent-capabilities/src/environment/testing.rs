use super::*;

pub fn invalidate(environments: &SessionEnvironments, message: impl Into<String>) {
    let mut state = environments.state.lock().expect("session environments");
    state.invalid = Some(message.into());
}
