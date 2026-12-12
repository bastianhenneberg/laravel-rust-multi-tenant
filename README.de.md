# Laravel Rust Tenancy

Mandanten für Anwendungen mit [Laravel for Rust](https://laravel.com/rust/docs): Jeder Mandant hat eine eigene PostgreSQL-Datenbank, und eine Anfrage läuft als der Mandant, dessen Host sie aufruft, unter einer Subdomain oder unter der eigenen Domain des Kunden.

Dies ist ein Community-Paket. Es wird nicht von Laravel gebaut, gepflegt oder empfohlen. English: [README.md](https://github.com/bastianhenneberg/laravel-rust-tenancy/blob/main/README.md).

**Unveröffentlicht.** Das Paket entsteht gerade; seine API ändert sich vor der ersten Veröffentlichung. Sicherheitslücken bitte vertraulich melden, wie in [SECURITY.md](https://github.com/bastianhenneberg/laravel-rust-tenancy/blob/main/SECURITY.md) beschrieben.

```rust,ignore
use laravel_rust_tenancy::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
```

- **Eine Datenbank je Mandant, nirgends `tenant_id`.** Modelle, Migrationen und alle Pakete bleiben, wie sie für einen Kunden sind. Eine Anfrage an den Host eines Mandanten läuft in `db::using_connection`: Jede Abfrage, die Sitzung, der Cache und die Queue gehen in seine Datenbank.
- **Eine Rolle je Mandant.** Die Verbindung eines Mandanten meldet sich mit einer Rolle an, die nur seine Datenbank öffnen darf: Eine Abfrage, die am Scope vorbeiginge, könnte trotzdem keinen anderen Mandanten lesen.
- **Am Host erkannt, vor allem anderen geprüft.** Die eigenen Hosts der Anwendung laufen als niemand, ein verifizierter Host eines Mandanten als dieser Mandant, jeder andere Host antwortet `404`, bevor irgendetwas eine URL daraus baut. Ein gesperrter Mandant antwortet `503`.
- **Verweigert, was geteilt wäre.** Sitzung, Cache oder Queue im Speicher, in Dateien, im Cookie, auf Redis oder fest an eine eigene Verbindung gebunden wären allen Mandanten gemeinsam; damit startet die Anwendung nicht.
- **Eine Abfrage je Anfrage.** Den Mandanten zu finden ist eine Abfrage in der zentralen Datenbank; der Pool eines Mandanten öffnet sich mit seiner ersten Abfrage und schließt seine Verbindungen nach einer Minute ohne.

## Voraussetzungen

- Laravel for Rust 0.3 mit PostgreSQL. `DATABASE_URL` nennt die zentrale Datenbank, als URL mit dem Schema `postgres`.
- Sitzung, Standard-Cache und Standard-Queue auf der Datenbank (oder die Queue `sync`).
- Zum Anlegen von Mandanten eine Rolle, die Datenbanken und Rollen anlegen darf (eine spätere Version legt Mandanten an; heute legst du sie selbst an).

## 1. Installieren

```shell
cargo add laravel-rust-tenancy
```

## 2. Provider registrieren

```rust,ignore
// src/app.rs
.with_providers(|providers| {
    providers.add(TenancyServiceProvider::new());
})
```

- `central_hosts([...])`: die Hosts der Anwendung selbst, die als niemand laufen. Ohne Angabe der Host aus `APP_URL`.
- `pool_size(n)`: höchstens so viele offene Verbindungen je Mandant; ohne Angabe 3.

Der Provider ersetzt die Host-Prüfung des Frameworks (`TrustHosts`, siehe [Lücken im Framework](#lücken-im-framework)) durch seine eigene und hängt seine Middleware ans Ende der globalen Middleware, vor die Gruppen `web` und `api`. Globale Middleware, die deine Anwendung anhängt, läuft im Scope des Mandanten; was sie voranstellt, läuft, bevor der Mandant bekannt ist.

## 3. Migrieren

```shell
laravel migrate
```

Die zentrale Datenbank bekommt `tenants` und `tenant_domains` neben deinen eigenen Tabellen.

## 4. Ein Mandant

Ein Mandant ist eine Zeile in `tenants` mit dem Namen seiner Datenbank und seiner Rolle, dem Passwort der Rolle, verschlüsselt mit dem Schlüssel der Anwendung, und mindestens einer verifizierten Zeile in `tenant_domains`. Datenbank und Rolle legst du heute selbst an:

```sql
CREATE ROLE tenant_acme LOGIN PASSWORD '...';
CREATE DATABASE tenant_acme OWNER tenant_acme;
REVOKE CONNECT ON DATABASE tenant_acme FROM PUBLIC;
```

```rust,ignore
let tenant = create!(Tenant {
    slug: "acme",
    name: "Acme",
    status: TenantStatus::Active,
    database: "tenant_acme",
    db_username: "tenant_acme",
    db_password: &password,
})
.await?;
create!(TenantDomain {
    tenant_id: tenant.id,
    host: "acme.example.com",
    kind: DomainKind::Subdomain,
    is_primary: true,
    verified_at: Some(Timestamp::now()),
})
.await?;
```

## Kein Schalter zur Laufzeit

Andere Pakete dieser Reihe lassen sich im laufenden Betrieb an- und ausschalten. Dieses nicht: Eine Anwendung wird mit Mandanten gebaut oder ohne, etwa hinter einem eigenen Cargo-Feature. Mandanten im laufenden Betrieb auszuschalten würde ändern, in welche Datenbank eine Anfrage schreibt, und die Daten eines Mandanten landeten in der zentralen Datenbank.

## Als Mandant ausführen

```rust,ignore
use laravel_rust_tenancy::{current, run};

let users = run(&tenant, async { User::query().count().await }).await??;

if let Some(tenant) = current() {
    // eine Anfrage an einen Host des Mandanten, oder Code in `run`
}
```

`current()` nennt den Mandanten nur, solange seine Verbindung die Standardverbindung ist: Code, der den Scope verlassen hat, sieht keinen. Nach einem neuen Passwort verwirft `forget(tenant.id)` die Verbindung des Mandanten; die nächste Anfrage baut sie neu.

## Lücken im Framework

Manches, was Mandanten brauchen, bietet Laravel for Rust 0.3 noch nicht. Das Paket überbrückt jede Lücke in einer Datei unter `src/framework_gaps/`, die sagt, was sie ersetzt, sobald das Framework es kann:

| Lücke | Überbrückung heute |
| --- | --- |
| Vertraute Hosts zur Laufzeit entscheiden | `TrustHosts` durch die Prüfung des Pakets ersetzt |
| Ein Schlüssel-Präfix je Mandant für Redis | Redis-Speicher mit Mandanten verweigert |

## Grenzen

- Nur PostgreSQL: Ein Mandant ist eine Datenbank und eine Rolle auf dem Server der zentralen Verbindung.
- Jobs, geplante Aufgaben und Migrationen je Mandant kommen in den nächsten Versionen. Bis dahin aus der Anfrage eines Mandanten nichts in eine andere Queue als `sync` schicken.
- `Tenant::query()` selbst läuft auf der Verbindung, die dort Standard ist, wo es aufgerufen wird; `Tenant::serving` und `Tenant::find_central` lesen immer die zentrale Datenbank.

## Entwickeln

- `cargo test` braucht PostgreSQL unter `DATABASE_URL` mit einem Benutzer, der Datenbanken und Rollen anlegen darf; die Tests legen je Mandant eine Datenbank und eine Rolle an und löschen sie wieder.
- `scripts/rust-like-ci.sh` führt den Rust-Job der CI in Docker aus, `scripts/deny-like-ci.sh` die Prüfung der Abhängigkeiten.

## Lizenz

MIT, siehe [LICENSE](LICENSE).
