# Regression suite scope

The main and renderer Vitest projects register 5,531 cases. The baseline at `caa527192` registered 11,062. Removing 5,532 cases and adding one catalog-wide invariant yields a net reduction of 50%. The count includes parameterized rows and environment-gated cases. Playwright and Rust tests have separate entry points.

Prefer tests that observe a failure at an application boundary. Examples include recovering a session after a restart, denying an unauthorized native request, resolving a provider through its actual protocol, and resetting only the data selected in Settings. Keep platform-specific behavior where it can fail independently. Run native smoke tests with their real host.

Provider defaults have a catalog-wide check for unique settings IDs and disabled initial state. Protocol-specific defaults and discovery have dedicated checks. Individual marketing links, display names and vendor icons have less direct coverage. Skill format tests exercise real conversions and round trips. The Memory test harness is exercised through its consumers.

Both verification and distribution run the same native smoke command. The Code Mode fixture that exercised child permissions, inspected the transcript, stopped an infinite loop and restarted the host has been removed. Native approval, cancellation and restart are exercised in the remaining host integration tests. Their combination inside Code Mode no longer has a dedicated cross-process regression test.

On macOS arm64, the retained tests reached 62,827 of the 65,322 distinct V8 execution ranges observed in passing baseline cases under tracked production and build sources (96.18%). This measurement covers executed code. It cannot measure which incorrect outputs would trigger an assertion.

The reduction also removes independent variations in settings presentation, CLI inputs, provider catalogs and service behavior. A passing retained test can exercise the same code while asserting a different result. Restore a focused case when an incident or a maintained contract needs that distinction.
