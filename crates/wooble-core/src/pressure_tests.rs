#[test]
fn memory_pressure_is_rate_limited() {
    assert!(super::pressure_due(None));
    assert!(!super::pressure_due(Some(std::time::Instant::now())));
    assert!(!super::should_trigger_memory_pressure(
        true,
        None,
        true,
        false,
    ));
    assert!(super::should_trigger_memory_pressure(
        true,
        None,
        true,
        true,
    ));
    assert!(super::should_trigger_memory_pressure(
        true,
        None,
        false,
        false,
    ));
    // Persistent overage is retried after the cooldown, including when video
    // initially deferred cleanup and memory subsequently became critical.
    let elapsed = std::time::Instant::now() - super::PRESSURE_COOLDOWN;
    assert!(super::should_trigger_memory_pressure(true, Some(elapsed), true, true));
    assert!(!super::should_trigger_memory_pressure(
        true, Some(std::time::Instant::now()), true, true,
    ));
    assert!(!super::should_trigger_memory_pressure(false, Some(elapsed), false, false));
}
