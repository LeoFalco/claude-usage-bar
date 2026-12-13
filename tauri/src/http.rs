use std::time::Duration;

/// Every request the app makes. Error statuses come back as responses, so callers can read
/// their headers (Retry-After) and decide what each status means.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into()
}
