# Periodic cookie persistence for Wooble

Source: servo-net 0.9.0 from crates.io (MPL-2.0), without the upstream integration tests.

Upstream writes cookies, HTTP auth and HSTS state only when Servo exits cleanly, so a crash loses
every login made since startup. The local change in resource_thread.rs also saves them every
30 seconds when they changed, through a temporary file and a rename. A failed write is logged
instead of panicking. When upgrading Servo, drop this patch if upstream saves the jar while running.
