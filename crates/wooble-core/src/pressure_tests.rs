use super::*;

fn cleaned(ago: Duration, ram_mb: f32, cooldown: Duration) -> Option<Pressure> {
    Some(Pressure { at: Instant::now() - ago, ram_mb, cooldown })
}

#[test]
fn memory_pressure_is_rate_limited() {
    assert!(!should_trigger_memory_pressure(true, None, 600.0, true, false));
    assert!(should_trigger_memory_pressure(true, None, 600.0, true, true));
    assert!(should_trigger_memory_pressure(true, None, 600.0, false, false));
    // Persistent overage is retried after the cooldown, including when video
    // initially deferred cleanup and memory subsequently became critical.
    let elapsed = cleaned(PRESSURE_COOLDOWN, 600.0, PRESSURE_COOLDOWN);
    assert!(should_trigger_memory_pressure(true, elapsed, 600.0, true, true));
    let recent = cleaned(Duration::ZERO, 600.0, PRESSURE_COOLDOWN);
    assert!(!should_trigger_memory_pressure(true, recent, 600.0, true, true));
    assert!(!should_trigger_memory_pressure(false, elapsed, 600.0, false, false));
}

#[test]
fn useless_cleanups_back_off_until_memory_grows() {
    let mut last = None;
    let mut cooldowns = Vec::new();
    for _ in 0..6 {
        let next = Pressure::next(last, 600.0);
        cooldowns.push(next.cooldown.as_secs() / 60);
        last = Some(next);
    }
    assert_eq!(cooldowns, [1, 2, 4, 8, 15, 15]);

    let backed_off = cleaned(PRESSURE_COOLDOWN, 600.0, MAX_PRESSURE_COOLDOWN);
    assert!(!pressure_due(backed_off, 610.0));
    assert!(pressure_due(backed_off, 800.0));
    assert_eq!(Pressure::next(backed_off, 800.0).cooldown, PRESSURE_COOLDOWN);
}
