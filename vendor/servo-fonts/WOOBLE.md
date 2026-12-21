# Wooble Windows font fallback

Source: servo-fonts 0.9.0 from crates.io (MPL-2.0). The workspace patches this
crate locally so the same code runs in ordinary and private Servo processes.
Only runtime sources and the normalized manifest are included. The upstream
integration tests and their font fixtures are omitted.

The local change in platform/windows/font_list.rs adds system font candidates
for Georgian, Georgian Extended and Georgian Supplement. No OS fonts are
redistributed. When upgrading Servo, check upstream fallback coverage and run
the georgian_diagnostics rendering test before dropping this patch.
