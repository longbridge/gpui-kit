# GPUI Kit-only compatibility probe

This is a separate Cargo workspace on purpose. Its only dependency is GPUI Kit:
there is no direct GPUI dependency, dev dependency, or crate alias to hide a
broken macro re-export. The fixture exercises the facade's Action and IntoElement
derives, actions! macro, and test attribute.

- 'cargo test --manifest-path tests/fixtures/kit-only/Cargo.toml' checks official GPUI.
- Add '--no-default-features --features fast' to check the GPUI Fast facade.
