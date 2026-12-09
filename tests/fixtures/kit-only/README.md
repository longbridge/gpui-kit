# GPUI Kit-only compatibility probe

This is a separate Cargo workspace on purpose. It checks that an application with
only a gpui-kit dependency can use the facade's Action and IntoElement derives,
actions! macro, and test attribute without a direct GPUI dependency or an alias.

Run `cargo check --manifest-path tests/fixtures/kit-only/Cargo.toml --tests`.
This currently reproduces the official GPUI 0.3.0 macro path issue; it should pass
before the migration is ready. To test execution as well, run the same fixture
with `cargo test` once the macro paths resolve.
