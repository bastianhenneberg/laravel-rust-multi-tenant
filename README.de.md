# Laravel Rust Multi-Tenant

Mandanten für Anwendungen mit [Laravel for Rust](https://github.com/laravel/rust-framework): eine PostgreSQL-Datenbank
und eine Rolle je Mandant, gefunden am Host, an den eine Anfrage geht.

Das ist ein Community-Paket. Laravel stellt es nicht her, pflegt es nicht und befürwortet es nicht.

[![crates.io](https://img.shields.io/crates/v/laravel-rust-multi-tenant.svg)](https://crates.io/crates/laravel-rust-multi-tenant)
[![docs.rs](https://img.shields.io/docsrs/laravel-rust-multi-tenant)](https://docs.rs/laravel-rust-multi-tenant)
[![CI](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/actions/workflows/ci.yml/badge.svg)](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/crates/l/laravel-rust-multi-tenant.svg)](LICENSE)

[English](README.md)

- **Eine Datenbank je Mandant, nirgends eine Spalte `tenant_id`.** Eine Anfrage an den Host eines Mandanten führt jede
  Abfrage, die Session, den Cache und die Warteschlange auf seiner Datenbank aus; Modelle und Migrationen bleiben, wie
  sie sind.
- **Eine Rolle je Mandant**, die seine eigene Datenbank öffnet und die keines anderen Mandanten.
- **Am Host gefunden, zuerst geprüft.** Ein unbekannter Host antwortet mit `404`, bevor irgendetwas anderes läuft, ein
  gesperrter Mandant mit `503`.
- **Lehnt ab, was Mandanten teilen würden.** Die Anwendung startet nicht mit Session, Cache oder Warteschlange im
  Speicher, in Dateien oder auf Redis, und nicht mit einem Session-Cookie für eine übergeordnete Domain.
- **Eine eigene Domain des Kunden**, bewiesen durch einen DNS-Eintrag, mit einer Antwort für einen Webserver, der
  Zertifikate bei Bedarf holt, etwa Caddy.
- **Mandanten anlegen, sperren und löschen** auf der Konsole, auf Seiten mit dem Feature `ui` und mit MCP-Werkzeugen
  mit `mcp`; die Datenbank eines gelöschten Mandanten wird vorher gesichert.
- **Worker und Scheduler je Mandant.** `tenants:work` startet einen Worker für jeden Mandanten mit fälligen Jobs,
  `tenants:schedule` führt den Zeitplan jedes Mandanten aus, `tenants:migrate` migriert sie alle.

Nur PostgreSQL.

## Schnellstart

Laravel for Rust 0.7 · Rust 1.99. Du brauchst PostgreSQL ab 16, mit Sitzung, Cache, Queue und den übrigen Speichern, die
die Anleitung nennt, auf der Datenbank, und zum Anlegen von Mandanten eine zweite Rolle, die Datenbanken und Rollen
anlegen darf: Ihre URL, `TENANCY_PROVISION_DATABASE_URL`, bekommen nur die Prozesse, die Mandanten anlegen, nie die
`.env`.

```sh
cargo add laravel-rust-multi-tenant
```

```rust
use laravel_rust_multi_tenant::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
```

```sh
laravel migrate
```

Leg vor dem ersten Mandanten diese Rolle an und schließ die zentrale Datenbank (hier `app`, genutzt von der Rolle
`app`), `postgres` und `template1` für `PUBLIC`: `tenants:create` lehnt ab, solange sie offen sind.

```sql
CREATE ROLE tenancy_provisioner LOGIN CREATEDB CREATEROLE PASSWORD '...';
GRANT CONNECT ON DATABASE app TO app, tenancy_provisioner;
REVOKE CONNECT, TEMPORARY ON DATABASE app, postgres, template1 FROM PUBLIC;
```

```sh
TENANCY_PROVISION_DATABASE_URL=postgres://tenancy_provisioner:...@db.example.com/app \
    laravel tenants:create acme --name "Acme Corp"
```

Die [Anleitung auf docs.rs](https://docs.rs/laravel-rust-multi-tenant) richtet den Server Schritt für Schritt ein (auf
Englisch) und sagt, wie Mandanten laufen, ihre eigenen Domains, das Löschen, die Worker und was das Framework noch nicht
bietet.

## Warum dieses Paket und nicht laravel-rust-tenancy

Auf crates.io gibt es weitere Crates für Mandanten mit Laravel for Rust. Am nächsten kommt diesem
[`laravel-rust-tenancy`](https://crates.io/crates/laravel-rust-tenancy), Ende 2026 als Beta: ebenfalls eine Datenbank je
Mandant, auf PostgreSQL und MySQL auf Wunsch mit eigener Rolle. Es läuft auch auf SQLite, findet den Mandanten auch über
Pfad oder Header, trennt Dateien und Broadcasts je Mandant und bringt Backups, Anmelden als anderer Benutzer und
gespeicherte Einstellungen je Mandant mit. [`laravel-tenanted`](https://crates.io/crates/laravel-tenanted) geht von
SQLite-Dateien aus und nimmt den Mandanten aus der Session, für eine Anmeldung, die zwischen Organisationen wechselt.
Nimm eines davon, wenn du etwas davon brauchst: Dieses Paket hat nichts davon.

Dieses Paket kann weniger und ist dabei strenger. Es läuft nur auf PostgreSQL, und jeder Mandant hat immer seine
eigene Rolle, sodass eine Abfrage, die am Scope vorbeirutscht, trotzdem keinen anderen Mandanten liest. Es startet
nicht, solange sich Mandanten den Speicher von Sitzungen, Cache, Queue oder Feature-Schaltern teilen würden; um
Dateien kümmert sich die Anwendung. Und es bringt mit, was der Betrieb für Kunden braucht: ihre eigenen Domains,
belegt durch einen DNS-Eintrag und mit Zertifikaten bei Bedarf, und Mandanten anlegen, sperren und löschen auf Seiten
und mit MCP-Werkzeugen, nicht nur in der Konsole.

Manches, was Mandanten brauchen, bietet Laravel for Rust 0.7 noch nicht. Das Paket springt für jede Lücke in einer Datei
unter `src/framework_gaps/` ein, und eine davon nutzt einen Typ aus dem Core-Crate des Frameworks,
`laravel-rust-core`, den das Crate `laravel` nicht exportiert. Ein Update des Frameworks kann das brechen, bis die Lücke
geschlossen ist.

## Stand

Früh und in Bewegung mit Laravel for Rust (0.x). Eine Minor-Version kann bestehenden Code brechen; jeder Bruch steht im
[CHANGELOG](CHANGELOG.md), mit den Schritten zum Umstieg. Sicherheitskorrekturen gibt es für die neueste Minor-Version:
Sicherheitslücken bitte vertraulich melden, wie in [SECURITY.md](SECURITY.md) beschrieben.

## Lizenz

MIT, siehe [LICENSE](LICENSE).
