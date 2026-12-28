# Changelog

All notable changes to this crate are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows [Semantic Versioning](https://semver.org).

## 0.9.1 – 2026-12-28

### Changed

- Text in the statements that make, look up and delete tenants is escaped by the framework (`Connection::escape`), so
  it means the same with `standard_conforming_strings` off. On a server with PostgreSQL's default, on, nothing changes.
  With it off, a backslash in the reason a dump failed, or in the central database's name, was read as an escape.

## 0.9.0 – 2026-12-27

The package runs on laravel-rust 0.7, and a change through the console notes the value it replaced, also when two come
at once.

### Upgrading

- Upgrade the application to laravel-rust 0.7 first, as its `docs/upgrade.md` describes for 0.6 and 0.7, and raise this
  dependency to `0.9` in the same step, with `mcp` together with `laravel-rust-mcp-access` 0.16 and
  `laravel-rust-api-tokens` 0.11.
- With `ui`, raise `laravel-rust-wayfinder` to `0.6`, run `laravel multi-tenant:ui`, then `laravel wayfinder:generate`.
- There is no migration of the package's. The new plurals and singulars of laravel-rust 0.6 change none of its names:
  the tables stay `tenants` and `tenant_domains`, and so do the routes' parameters. If a model of yours reads from
  another table now, that holds in every tenant's database.

### Changed

- **Breaking:** the package needs `laravel-rust` 0.7, with `ui` `laravel-rust-wayfinder` 0.6 and with `mcp`
  `laravel-rust-mcp-access` 0.16.

### Fixed

- A change of a tenant's primary host or of a setting through the console waits for another one of the same tenant, and
  `TenantChange::old` is the value it replaced. Before, two at once could both note the value from before the first, and
  of two primary hosts made at once the second was refused with `409`. `TenantOperator` is unchanged.

### Documentation

- The guide's middleware for error pages in the visitor's language sets the language and leaves the page to the
  framework. It is for laravel-rust-localization 0.9 and newer, which no longer has the `Scope` the old one used.
- The guide says that only the console and its MCP tools call `noted`: the commands, such as `tenants:suspend`, and the
  package's functions change a tenant without an entry in the application's log.

## 0.8.1 – 2026-12-26

### Fixed

- With `mcp`, the tenants' tools refuse a field they don't take under its own name instead of passing over it, after
  the operator's right, the tenant and its state are checked; what the tool did is rolled back, and changing a
  setting, which the tenant's own database keeps, refuses it before it writes. It needs laravel-rust-mcp-access
  0.15.2, which the dependency now names, and each tool's schema says `additionalProperties: false`.

## 0.8.0 – 2026-12-26

The label of a tenant's setting and of its choices is a `Text`, which only `text!("…")` makes, and the package says it
in the language of the request.

### Upgrading

- Wrap each label of `TenantSetting::new`, `TenantSetting::switch` and `TenantChoice::new` in `text!`, which the crate
  re-exports, and pass the English text where you passed a key or a text you translated yourself:
  `TenantSetting::switch("billing", text!("Billing"), on)`. A key by name, such as `app.modules.billing`, doesn't
  compile, nor does a plain string. Your application's `lang/<locale>.json` has the label's translation by its English
  text; the package translates it when the setting is made, so make the settings in `tenant_settings`, as before.
- With `mcp`, raise `laravel-rust-mcp-access` to 0.15 and `laravel-rust-api-tokens` to 0.10 in the same step.
- With `ui`, run `laravel multi-tenant:ui`, as after every update. There is no new migration.

### Changed

- **Breaking:** `TenantSetting::new`, `TenantSetting::switch` and `TenantChoice::new` take the label as a `Text` and
  put it into `label` in the request's language, so the console's page and its tools show the same words. Made outside
  the application, as in a plain unit test, they panic, as `lang::get!` does. The crate re-exports `Text` and `text!`
  from `laravel-rust-support` 0.2.1.
- A switch's choices are `On` and `Off`, with their German in the package's `lang/de.json`, where they were keys of the
  console's own wording, `tenants.settings.on` and `tenants.settings.off`.

### Removed

- On the console's page, the lookup of a setting's label among the application's and the console's wording: the label
  arrives in the reader's language.

## 0.7.0 – 2026-12-25

The console's tools run on laravel-rust-mcp-access 0.14.

### Upgrading

- With `mcp`, raise `laravel-rust-mcp-access` to 0.14 in the same step. Without `mcp` nothing changes.
- An entrance of your own for agents hands out only the tools you give it: one that has `tenant_delete` lets its agents
  delete the tenants the person they act as may delete.
- With `ui`, run `laravel multi-tenant:ui`, as after every update. There is no new migration.

### Changed

- **Breaking:** with `mcp`, `mcp::TenantHolder` and `mcp::tools` build on `laravel-rust-mcp-access` 0.14.

## 0.6.0 – 2026-12-24

Discarding a tenant never drops a role or database that wasn't made for it, and the console says what it refuses in
the reader's language.

### Upgrading

- Before you raise this dependency, run `tenants:discard` for each tenant `tenants:list` shows as `provisioning`. A role
  made by an earlier version lacks the mark this one looks for, so a tenant left half made keeps its role and database
  when it is discarded afterwards; the log names the role, for you to drop by hand. Tenants that are active or suspended
  need nothing.
- A client that read a refusal's key, such as `tenants.refused.slug_reserved`, under `errors` gets a sentence now.
  `Refusal::key` is gone; compare with the `Refusal` itself, or use `Refusal::message`, its English.
- With `mcp`, raise `laravel-rust-mcp-access` to 0.13 and `laravel-rust-api-tokens` to 0.9 in the same step.
- Remove `describe` from your `TenantHolder`: the tools are described in the language `lang::set_locale` chose for the
  request, or `APP_LOCALE`.
- German comes with the package, so translations of `tenants.refused.*` in your application can go. For another language
  or your own wording, put the English text in your `lang/<locale>.json`, as listed in the package's `lang/de.json`.
- With `ui`, run `laravel multi-tenant:ui` and `laravel wayfinder:generate`, as after every update. There is no new
  migration.

### Security

- `tenants:discard` drops only a role that was made for the tenant, and the database that role owns. It took any role
  of the tenant's name for the tenant's, so one that someone else had made, whose name had stopped the run in the first
  place, was dropped together with its database. A role now bears a comment that ties it to the tenant's row, written in
  the step that makes it.
- A tenant can't keep its deletion waiting without end. Whoever knew its password could sign in again after its sessions
  were ended, and lock a table `pg_dump` then waited for. The dump now gives up after ten seconds: nothing is dropped,
  and the tenant stays suspended with why.

### Fixed

- What work inside `tenancy::run` registers with `laravel::context::on_finish` runs when the work ends, as the tenant.
  It was dropped without a word.
- A role someone else makes while the reply to the tenant's own is lost isn't taken for the tenant's.
- A JSON client of the console gets a refused field's message in words, not a key only the pages knew.
- The pages take the wording an application gives them from laravel-rust-localization 0.9 too, which shares every text
  by its whole key. They looked for the groups of earlier versions only, and showed their own.
- Work inside `tenancy::run` speaks the language `lang::set_locale` chose for its caller, as documented, and so do the
  jobs it dispatches. It fell back to `APP_LOCALE`, so the console named a tenant's settings in the application's
  language rather than the reader's.
- A message about a field of the console names it in the reader's language, in German `Kürzel` rather than `slug`. The
  fields have labels of their own for it, so the English says `The tenant slug field is required.`

### Changed

- Deleting a tenant also drops what its role set for itself (`ALTER ROLE … SET`), before the dump.

### Removed

- `Refusal::key` and `TenantHolder::describe`; `Refusal` displays its English message.
- `PROOF_LABEL`: a domain says the whole name of its TXT record, `TenantDomain::proof_name`.

### Documentation

- The README and the guide name the oldest PostgreSQL the package runs on, 16.

## 0.5.0 – 2026-12-23

The package runs on `laravel-rust` 0.5, with `laravel-rust-mcp-access` 0.12 for the `mcp` feature, and a lost
connection while a tenant's role or database is made no longer stops the tenant.

### Upgrading

This release requires laravel-rust 0.5. Upgrade the application to laravel-rust 0.5 first, as its `docs/upgrade.md`
describes, and raise this dependency to `0.5` in the same step, with `laravel-rust-mcp-access` 0.12 if the application
uses `mcp`: an application on laravel-rust 0.5 can't use a package built for 0.4. With `ui`, raise
`laravel-rust-wayfinder` to 0.5 as well and run `laravel multi-tenant:ui`. The package depends on the framework's core
of the version laravel-rust 0.5 pins, 0.5.0. Nothing else changes for an application.

### Fixed

- A lost connection while a tenant's role or database is made doesn't stop the tenant. laravel-rust 0.5 runs a
  statement once more on a new connection when the old one drops, and the second `CREATE` found what the first had
  made: the run stopped, and the role it had made stayed behind. The run now takes the role as the tenant's when no
  role of that name was there before, and the database when the role it just made owns it. A role or database of that
  name made by anyone else still stops the run and is left as it is.

### Changed

- `tenants:domains:check` checks in the command itself again instead of in a task it started for that. laravel-rust
  0.5 keeps large futures off the stack in debug builds, so a scheduled run no longer overflows it.

## 0.4.4 – 2026-12-21

What a tenant set up beforehand can no longer keep its own deletion from dumping or dropping its database.

### Security

- Deleting a tenant first sets its database and role back as they were made, from the central database: the role gets
  its password again, its sessions are ended, the database's settings for every session are reset, it is no template,
  has no connection limit, and the role may connect. The role owns the database and could change each of these, so
  that `pg_dump` couldn't sign in or connect (a new password, a `local_preload_libraries` that isn't there, a
  connection limit of 0, `CONNECT` taken from itself), waited behind a lock an open session held, or the database
  couldn't be dropped (`IS_TEMPLATE true`), and the deletion failed every time. `pg_dump` also starts with options that
  go before what the role sets for itself (`ALTER ROLE … SET`). When the dump fails, the provisioning role gives up the
  tenant's role again, as making a tenant does.
- Not covered: the role may still sign in, so a session opened anew between setting back and the dump or the drop can
  still fail the deletion. That stays safe, as before: nothing is dropped without a dump, the tenant stays suspended or
  being deleted with why, and deleting it again sets everything back first; the guide says more. A table with
  `FORCE ROW LEVEL SECURITY` still stops the dump: the tenant stays suspended with "row-level security" in its failure,
  and the guide says how to go on.

### Tests

- The tools are refused, by field, each change the tenant's or the domain's state doesn't allow, as the pages are.
- The tenant list and a tenant's page read as often for several tenants and domains as for one, as JSON and as pages;
  the count leaves out the sweeps of expired sessions and cache entries, which run by lottery.
- A test that waits for a queued job's marker fails when it never comes; the lock test lets the lock go once the
  caller was refused it, not after a pause.

## 0.4.3 – 2026-12-20

The folder of deleted tenants' dumps can no longer be one the application serves or its own, a fault in the
configuration no longer reaches the answer to a request, and the guide says how to restore a dump without a superuser's
rights.

### Upgrading

- An application whose `keep_deleted_in` names its base path or a folder above it, `storage` itself, or a folder in
  `public` or on a local disk with a mount no longer starts. It stops with one of:
  - "tenancy: the folder for deleted tenants' dumps `<folder>` is the application's base path or a folder above it,
    which every dump would make `0700`: name a folder of their own with `keep_deleted_in`"
  - "tenancy: the folder for deleted tenants' dumps `<folder>` is `storage` itself, which every dump would make
    `0700`: name a folder of their own with `keep_deleted_in`"
  - "tenancy: the folder for deleted tenants' dumps `<folder>` is in `<root>`, which the application serves over HTTP
    as `public`, so a deleted tenant's data would be served by the application: name a folder it doesn't serve with
    `keep_deleted_in`"
    (for a disk, "as the disk `<name>` at `<mount>`" instead of "as `public`")

  Give `keep_deleted_in` a folder of the dumps' own outside those, or leave it out for
  `storage/app/tenants/deleted`, and move the dumps that are there. The default folder starts as before, unless a disk
  with a mount holds it. This is a security fix, which is why it comes in a patch.

### Security

- The folder of deleted tenants' dumps is refused when the application serves it over HTTP: in `public`, or on a local
  disk with a mount (`public` at `/storage` and `local` at `/storage/private/local` by default), also one it serves
  only with signed URLs, which the application's code may hand out. A dump holds all of a tenant's data, and the
  application itself reads the folder, so its `0700` kept no one out. The check follows the links of the part of the
  path that is there already and takes a `..` behind a link as the kernel does, so `public/storage` is found as the
  public disk; a link made later it can't see.
- A fault in the configuration that keeps the application from starting is a plain error, which reaches the log and
  the console. It was an HTTP error: a router that boots at its first request, such as a test application or a
  serverless start, answered that request with the fault as its `500` message, also without debug mode.

### Fixed

- The folder of deleted tenants' dumps is also refused when it is the application's base path, a folder above it, or
  `storage` itself: every dump made it `0700`, so the web server or anyone but the application's user lost them.
- A dump that couldn't be given its name is reported as such ("couldn't be named"), no longer as one that couldn't be
  closed.

### Documentation

- The guide says how to restore a tenant's dump: never as a superuser, into a database the tenant's role owns, loaded
  in a session whose signed-in user has at most the tenant's rights. `SET ROLE` or `SET SESSION AUTHORIZATION` in a
  superuser's session is no line, as the dump can reset either. Before, it said to restore with
  `pg_restore --create`, which in practice runs as `postgres`.
- The guide says what the tenant's role may do to its database as its owner (what every session there starts with, its
  connection limit, `CONNECT`), and how to undo that from another database or override it for one session.
- The guide says that the dump folder needs a file system with hard links, which a network share (CIFS) or a FUSE one
  may not have, and what deleting does there.
- The 0.4.1 entry names that 0.4.0 couldn't dump into a relative folder at all when `APP_BASE_PATH` was set.

## 0.4.2 – 2026-12-18

### Documentation

- The README is short: what the package does, a quick start, when to take laravel-tenanted instead and its status,
  with a note at the top that this is a community package, not made by Laravel. The reference moved to the guide on
  docs.rs (`docs/guide.md`, the crate documentation), whose examples compile as doctests.
- The crate metadata says it is a community package.
- The quick start first names what the package needs, with Laravel for Rust 0.4 and Rust 1.99, and its steps run in
  the order shown.

### Security

- Requires `laravel-rust-mcp-access` 0.11.2 or newer, with its fixes that keep secrets out of the MCP log. This
  package's own lock file doesn't change an application's: an application whose `Cargo.lock` holds an older version runs
  `cargo update -p laravel-rust-mcp-access`.

## 0.4.1 – 2026-12-18

A tenant's dump gets its name only once it is whole, and never one another dump has. Deleting a tenant from the console
decides on its row as it is once the change holds it, a setting changed through MCP keeps its note when its call runs
again, and a name of only braille blanks is refused as empty.

### Documentation

- docs.rs documents every feature, so the console's pages (`ui`) and MCP tools (`mcp`) are there too.
- The 0.4.0 entry on a request that names no valid host is under "Fixed", not "Security": a client may name
  `localhost` itself, so it guards no boundary.
- The README says that the folder of deleted tenants' dumps belongs to the package, which sets it to `0700` on every
  dump, and which files it writes and removes there.

### Fixed

- A tenant's dump is written under a hidden name of its process (`.<slug>-<time>.<pid>.dump.tmp`) and gets its own
  name only once it is whole: a `pg_dump` that fails or is stopped halfway no longer leaves half a dump under a dump's
  name. A second dump of the same slug in the same second is named `<slug>-<time>-2.dump`; before, it overwrote the
  first, or, when it failed, removed it.
- A relative folder given to `keep_deleted_in` is under the application's base path (`APP_BASE_PATH`), as `storage`
  is. Before, it was under the folder the process started in, which a worker under a process manager may not share
  with the application; with `APP_BASE_PATH` set, 0.4.0 couldn't dump into a relative folder at all, so no tenant
  could be deleted.
- A tenant's name of only braille pattern blanks (U+2800), alone or with white space, is refused as an empty one, with
  `tenants.refused.name_length`: it looks empty, which 0.4.0 meant to refuse. A blank between other characters stays
  allowed.
- Deleting a tenant from the console or its MCP tool decides between deleting and discarding on the tenant's row as it
  is once the change holds it, not on the tenant read before. A failed making that another run finished meanwhile was
  discarded on the old status, and noted so, while the job that discards found nothing to do: the note named a change
  that didn't happen. It now answers `422`, as for an active tenant, and notes nothing.
- A tenant's setting changed through the MCP tool is noted also when the call runs again after a conflict. The setting
  lives in the tenant's database, which the call's transaction doesn't reach: the second run found the value the first
  had set, whose note was undone, and left it without one. A setting is now set and noted on every change asked for,
  also one to the value it has; the console's pages ask only for changes.

## 0.4.0 – 2026-12-17

A change made in the console is kept only together with its note. A request that names no host is for none of the
application's own, a tenant's name holds only characters that are shown as text, the central database's name is read
decoded, as the driver reads it, and a tenant's lock waits a moment for a holder that just ended.

### Upgrading

- `TenantOperator::noted` now runs inside the transaction on the central connection that makes the change. Keep it
  short: no mail, no HTTP call, no `outside_transaction()`; what has to follow the change goes into a job or
  `db::after_commit`. Its own `db::transaction` becomes a savepoint. An error it returns now undoes the change. Two
  things that worked in it before now fail: a query from a task it starts with `task::spawn`, and, on PostgreSQL, a
  statement it lets fail and goes on after, which ends the whole transaction; wrap such a statement in a
  `db::transaction` of its own.
- A request that names no host the framework takes (no `Host`, an empty or a broken one) answers `404`. The framework
  reads such a request as made to `localhost`, so with `localhost` among the application's own hosts it was served as
  one of them. A request to `localhost` itself is served as before, and so are the requests a server makes to the
  application's own port, such as `/up` and the web server's `tls-ask` at `127.0.0.1`.
- A new tenant's name is refused when it holds a character that isn't shown as text: one of the Unicode categories
  control (Cc, a tab and a line break included), format (Cf: the bidi embeddings, overrides, isolates and marks, the
  zero-width space, the byte order mark, the tag characters), private use (Co) or line and paragraph separator (Zl,
  Zp), a default ignorable code point (the Hangul fillers, the combining grapheme joiner, the variation selectors), or
  a noncharacter. The form and the tool `tenant_create` answer with the field `name` and
  `tenants.refused.name_characters`, and `create_queued` with `422`. Three uses stay allowed: the joiners U+200C and
  U+200D between two characters that are shown, as Persian and Indic words and emoji sequences such as a family need
  them, and the presentation selectors U+FE0E and U+FE0F right after a character that is shown, as in an emoji. An
  emoji flag of a region, made of tag characters, is refused. So is a variation selector in a Japanese name, as in the
  registered spelling of 葛城: the character without its variation is the same word. Tenants made before keep their
  names. `Refusal` has the new variant `NameCharacters`. Run `laravel multi-tenant:ui` for the new key's words, in
  English and German; `assert_ui_current` fails until then.
- A central database whose name in `DATABASE_URL` is percent-encoded (`my%5Fapp`) now names a new tenant's database
  after the decoded name (`my_app_acme`), as the driver connects to it. A tenant made before keeps the database its
  row names.

### Security

- A change made in the console's pages is kept only together with its note. Before, a tenant was suspended, activated,
  deleted, made or discarded, and a domain added, removed or made primary, even when `noted` failed afterwards: the
  caller saw an error, and the application's audit log had no entry for a change that was made. The change and its
  note now share one transaction on the central connection, and a job the change queues is pushed only once it
  commits. A setting lives in the tenant's database, which that transaction doesn't reach: it is noted first, and the
  note is undone when setting it fails; only a commit of the central database that fails after the setting was set
  leaves it without its note. The MCP tools already ran in the transaction of their call.
- A tenant's name holds only characters that are shown as text: none that turns the direction of its text, which a
  mail or a page would show as another name, none that breaks it into lines, and no tag characters, which carry text a
  reader doesn't see and a program reading the name does, and none a renderer shows as nothing, such as a Hangul
  filler, which made a name that looks empty; a NUL in it answered `500`. See "Upgrading".

### Added

- Dependency `icu_properties` 2.4 (Unicode-3.0, ICU4X of the Unicode Consortium), already in the build through
  `hickory-resolver`: the rule for a tenant's name goes by the Unicode properties of its characters.

### Fixed

- A request that names no valid host is no longer served as one to `localhost`, which may be one of the application's
  own hosts; see "Upgrading". This is no boundary: a client that sends `Host: localhost` is served as before, so keep
  `localhost` out of the application's own hosts in production. A name looked up among the hosts that is no customer's
  domain, such as an address, is looked up as hosts are kept, without the dot that may end it.
- Deleting a tenant again after a try that was stopped while it dropped the tenant's database goes on to the end. The
  server went on dropping the database; the next try still saw it, its dump found it gone, and the tenant stood
  suspended without a database. A dump that fails now asks once more whether the database is there.
- Making, discarding or deleting a tenant right after a run on it ended no longer answers `422` "being made right
  now". A run that refused or failed under a tenant's lock dropped the lock with its connection, which the database
  server frees only once it notices the connection closed; every run now ends its lock before it returns, on every
  way it ends, and an error in ending it doesn't hide the run's own answer. A killed process still ends its lock that
  way, so taking a tenant's lock asks again for up to a second before it refuses.
- The central connection's database and host are read from its URL decoded, as the driver reads them. With a name
  like `my%5Fapp`, the tenants' databases were named after the encoded text, and the check that refuses a central
  database open to every role asked about a database that doesn't exist, and so let it pass.

## 0.3.1 – 2026-12-17

### Fixed

- In a debug build, the scheduler no longer overflows its stack when it runs `tenants:domains:check`, which the provider
  schedules every minute: a test of the application that runs `schedule:run` aborted. laravel-rust 0.4 runs a
  scheduled command in frames that take most of the 2 MiB of a thread's stack there. The command now checks the domains
  in a task of its own, which starts at the foot of the stack. A release build, with its smaller frames, wasn't
  affected.

## 0.3.0 – 2026-12-17

### Upgrading

- Requires laravel-rust 0.4 and, with `ui`, laravel-rust-wayfinder 0.4; with `mcp`, laravel-rust-mcp-access 0.11,
  together with every other package of the application that runs on it, in its version for laravel-rust 0.4.
  laravel-rust 0.4 closes several request and WebSocket memory amplification paths. Your code changes only where
  laravel-rust's own upgrade guide says so.
- A domain ending in two dots is refused when added, instead of being saved without them; see "Changed". Domains
  saved before keep answering: no customer's domain was ever saved with a dot at its end.
- An application doesn't boot when the domain in `subdomains_of`, or without it the host in `APP_URL`, has a port or
  ends with a dot; drop them. A tenant made under it kept a subdomain with them, such as `acme.example.com:8080`,
  which no request reaches: drop them from its `host` in `tenant_domains` too.

### Changed

- A host name ending in two dots or more, such as `shop.example.com..`, is no longer read as `shop.example.com`
  anywhere: adding it as a tenant's domain is refused as no host name (`tenants.refused.host_name`), and
  `TenantDomain::find_by_host` and `Tenant::domain` find nothing for it. One dot at the end is dropped as before.
- The domain of tenants' subdomains, from `subdomains_of` or else from `APP_URL`, stops the boot when it has a port or
  a dot at its end, as a central host already did, and the message names where it comes from. Before, a tenant made
  under it got a host such as `acme.example.com.`, which no request reaches.

### Fixed

- Security: the web server gets no certificate at `tls-ask` for another spelling of a tenant's host, which no request
  is answered at: one in full-width letters, with an ideographic full stop (`。`) or with an escaped dot (`%2E`).
  `tls-ask` read such a name as the tenant's host, said yes to every one of them, which are many for each host, and
  didn't count them towards its limit for a flood of names. It now says yes only to a name as a request's host has
  it; any other is refused and counted. Since 0.1.0.
- The web server gets no certificate for a host ending in two dots, such as `acme.example.com..`, at `tls-ask`, as no
  request to that host is answered either: both read a host with one rule, which drops only the dot that ends a fully
  qualified name. Before, `tls-ask` dropped every dot at the end and said yes to a host whose requests answer `404`.

### Documentation

- The examples of the crate's documentation compile as doctests instead of being `ignore`d: the provider, `routes`,
  `run`, `TenantOperator` and `mcp::TenantHolder`, each with the user model the README's examples share.
- The stand-ins under `src/framework_gaps/` name laravel-rust 0.4, which still offers none of the eight wishes.

## 0.2.1 – 2026-12-16

### Fixed

- A request to a host with the dot that ends a fully qualified name, such as `acme.example.com.`, runs as the tenant
  at `acme.example.com` instead of answering `404`, and at the application's own host as nobody, as laravel-rust-oauth
  already reads such a host. A tenant's other host with the dot leads to its primary host, as without it; two dots stay
  `404`.

### Documentation

- The README's examples compile as doctests instead of being `ignore`d: `docs/readme-examples.md` has each one with
  what it needs around it, and `tests/readme.rs` keeps both READMEs showing the same code. The crate ships the file,
  so its doctests compile from the published crate too. The listener of "Deleting a tenant" returns `Ok(())` after
  queueing its job: `dispatch()` gives the job's id.

## 0.2.0 – 2026-12-16

Built on laravel-rust-mcp-access 0.10. A tenant's jobs send their mails under the tenant's name, deleting a tenant
tells the application so it can remove the tenant's files, and a flood of made-up names at `tls-ask` no longer costs
the database a query per name.

### Upgrading

- With the feature `mcp`, raise laravel-rust-mcp-access to `0.10` in the same step, as its README's "Upgrading from
  0.9" describes: `McpHolder::may_reach` takes a `Reach`, `resource` takes the issuer, and `mcp-access.conflict` needs
  a translation. `mcp::TenantHolder` and `mcp::tools` are unchanged.
- A tenant's process gets the tenant's name as `APP_NAME` instead of `TENANCY_TENANT_NAME`. Code that read
  `config().app.name` in a tenant's job and expected the application's name gets the tenant's; `current()` names the
  tenant as before.
- `tls_asks_per_second` counts in each process of the application instead of in the cache store: with several web
  processes, the web server may get that many refusals a second from each.

### Added

- `TenantDeleted { tenant_id, slug }`: dispatched once a deleted tenant's database and role are dropped, before its
  rows go, so the application removes what it keeps of the tenant elsewhere, such as its files. A listener that fails
  leaves the tenant being deleted with why, and deleting it again dispatches the event again.

### Changed

- A tenant's process runs with the tenant's name as `APP_NAME`, so its queued mails carry it, in `app_name` and as the
  sender's name, unless the operator named a sender of their own in `MAIL_FROM_NAME`. The cache prefix and the session
  cookie stay the application's, so a tenant's jobs see what its requests cached.
- `/tenancy/tls-ask` looks up each name on its own only up to the limit. Past it, a name is found among the hosts that
  answer, read once a second: a flood of made-up names costs the database one query a second instead of two per name,
  also when they are asked at the same time: during a reading, a host among those read last is answered at once and
  any other name waits for it, up to a second. A tenant's host still gets its certificate. Up to the limit a name is
  one query, as before.
- laravel-rust-mcp-access 0.10: a writing tool's call that the database ends for a conflict with another runs again.
  What the tools write goes to the central database in the call's transaction, so nothing is created, queued or noted
  twice.

### Documentation

- How a refused host's error page comes in the visitor's language: a middleware the application prepends renders the
  refusal, which the framework would render after all middleware, outside of any language.
- A mail sent at once, not queued, in a request to a tenant's host still carries `APP_NAME`; the framework reads the
  name once per process.

## 0.1.0 – 2026-12-15

### Added

- `TenancyServiceProvider`: the `tenants` and `tenant_domains` tables, the tenant found by the request's host before any
  other middleware, and the checks that keep an application from starting where tenants would share a store, a session
  cookie or broadcast channels, where the central URL would override a tenant's role, or where a tenant's process sees
  the provisioning connection.
- `run` and `current`: work run as a tenant, on its database with its role.
- `Tenant`, `TenantDomain`, `TenantStatus` and `DomainKind`; `connection_name` and `forget`.
- `tenants:work`, `tenants:schedule` and `tenants:migrate`: a tenant's jobs, scheduled tasks and migrations, each in a
  process of the application started for the tenant. A job queued as a tenant marks it in the central database, so no
  process or connection waits per tenant; after each process of a tenant, and hourly for all, the time of its next job
  is noted again. A tenant whose process fails is reported and tried again later each time (`--backoff`), also while new
  jobs come in, without holding up the others; a worker makes way for waiting tenants after `--max-time`, and a
  scheduler still running is not started again. A tenant's process refuses to start unless it runs as the tenant's role
  on the tenant's database. `TenancyServiceProvider::program` names the program they start.
- `Tenant::primary_host`, and `current` in a tenant's process.
- `tenants:create`, `create` and `NewTenant`: a tenant with its subdomain, a role and a
  database of its own, the application's migrations and its setup command (`TenancyServiceProvider::setup_command`),
  all of it or none of it, through `TENANCY_PROVISION_DATABASE_URL`, which a tenant's process never sees.
  `TenancyServiceProvider::subdomains_of` and `reserved`; `TenantStatus::Provisioning`. A tenant's slug, database and
  role never change.
- `tenants:list`, `tenants:suspend` and `tenants:activate`.
- `tenants:discard` and `discard`: a tenant a killed run left half made is removed, its database only if its role
  owns it. Making a tenant runs to its end, or back, in a task of its own, so a caller that stops waiting doesn't stop
  it halfway; `ProvisionTenant` waits up to 30 minutes. Two runs for one tenant never overlap.
- `create` refuses while the central database, `postgres` or `template1` is open to every role, which a tenant's
  role could then open too.
- A customer's own domain: `Tenant::add_domain`, `Tenant::domain`, `TenantDomain::verify`, `make_primary`, `remove`,
  `find_by_host` and `proof_name`, and the commands `tenants:domains`, `tenants:domains:add`, `tenants:domains:primary`
  and `tenants:domains:remove`. A domain answers once a TXT record at `_tenancy.<host>` shows its token; a name outside
  ASCII is kept in Punycode. Until proven, a domain is a claim: several tenants may claim one host, the first to prove
  it gets it and the other claims are dropped (`Verification::Taken`), so a claim no one proves blocks no one. Only
  records of `_tenancy.<host>` or of its CNAME's target count. One proven row per host and one primary host per tenant,
  which the table enforces.
- `tenants:domains:check`, which the provider schedules every minute in the central scheduler only: claims every 10
  minutes, dropped after 72 hours unproven; proven and lapsed ones daily, at most 1000 a run; one whose record is gone
  for 7 days no longer answers (`TenantDomain::lapsed_at`), is dropped 7 days after that unless its record shows again,
  its tenant's subdomain becomes primary again if it was, and `DomainLapsed` is dispatched. A name server that gives no
  answer changes nothing. `DomainChecks`, `TenancyServiceProvider::domain_checks` and `nameservers`.
- A tenant's other hosts answer `308` to its primary host, with the same path and query.
- `GET /tenancy/tls-ask?domain=<host>` for a web server that gets certificates on demand: `200` for the application's
  own hosts and the proven hosts of active tenants, every time, asked only by the web server on the same machine; past
  20 names a second it turns down, `429` (`TenancyServiceProvider::tls_asks_per_second`).
- `tenants:delete`, `delete`, `delete_queued` and the job `DeleteTenant`: a suspended tenant, once its slug confirms it,
  is dumped with `pg_dump` into a private folder (`TenancyServiceProvider::keep_deleted_in`, by default
  `storage/app/tenants/deleted`), then its database, role and rows are dropped; a failed dump drops nothing and
  suspends the tenant again, with what `pg_dump` said. When the role isn't dropped after the database, deleting again
  goes on without a second dump. `TenantStatus::Deleting`, whose hosts answer `404`.
- `create_queued` and `ProvisionTenant { tenant_id, admin }`: the row and subdomain at once, the rest on the central
  worker; a run that fails keeps the row with why in `Tenant::failure`. `DiscardTenant` removes it from a page.
- `QUEUE`, the queue `tenancy`, which only a worker of its own with `TENANCY_PROVISION_DATABASE_URL` works. A process
  holding that URL makes itself not dumpable when it boots, so no process of the same user reads it from
  `/proc/<pid>/environ`; a program it starts doesn't get it: a tenant's process starts without it, `pg_dump` with only
  `PATH`, `HOME` and the language of the environment.
- The console: `routes` (pages with the feature `ui` and `laravel multi-tenant:ui`, JSON without it) and, with the
  feature `mcp`, `mcp::tools` and `mcp::TenantHolder`, for whom `TenantOperator::may_operate_tenants` says yes, at the
  application's own hosts only. `is_central`, for what of the application belongs to the whole installation.
  `TenantOperator::noted` hears of every change (`TenantChange`, `TenantAction`);
  `TenantSetting` and `TenantChoice` let the console set what the application offers, in the tenant's scope.
  `Refusal` names why an input can't be taken, as a key of the package's wording in German and English.
- `CheckDomain`: looks at a customer's domain's record soon, as the console's "check now" does.
- `run` gives a tenant's work a context of its own: a feature flag's value or a `laravel::once` value the caller read
  before no longer reaches the tenant's work, nor the tenant's back to the caller. Dependency `laravel-rust-core`
  (MIT, the framework's own core, the version laravel-rust pins), as `laravel_core`, for it.
- Dependencies, each optional: `laravel-rust-wayfinder`, `laravel-rust-support` and `ts-rs` with `ui`,
  `laravel-rust-mcp-access` and `serde_json` with `mcp`; `rustix` 1.1 on Linux for `PR_SET_DUMPABLE`.
- Dependency `hickory-resolver` 0.26 (MIT/Apache-2.0), without its default features: the framework has no DNS client,
  and the standard library can't ask for TXT records.
