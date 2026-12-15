# Security policy

## Supported versions

Until 1.0, security fixes go to the latest minor release only. A fix comes as a new patch version of that minor
(for example 0.3.1 after 0.3.0); older minors don't get one. To receive fixes, stay on the latest minor release.

| Version          | Security fixes |
| ---------------- | -------------- |
| latest 0.x minor | yes            |
| older 0.x minors | no             |

## Reporting a vulnerability

Please don't report a vulnerability in a public issue, pull request or discussion. Report it privately through
GitHub instead: open the [Security tab](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/security) and choose
[Report a vulnerability](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/security/advisories/new). Only the maintainers
see your report.

A good report contains:

- the affected version or versions,
- what an attacker can do and what they need for it (configuration, features, permissions),
- the steps or a minimal example that reproduce it,
- a fix or a way to mitigate it, if you have one.

## What happens next

We aim to acknowledge your report within seven days and to keep you informed until it is resolved. This is an
intention, not a guarantee.

Once a fix is released, we publish a GitHub security advisory, crediting you if you wish, and submit it to the
[RustSec Advisory Database](https://rustsec.org), so that `cargo audit` and `cargo deny` warn everyone who uses an
affected version.
