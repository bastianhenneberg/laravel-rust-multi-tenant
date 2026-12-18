# Laravel Rust Multi-Tenant

Dies ist ein Community-Paket. Es wird nicht von Laravel gebaut, gepflegt oder empfohlen. English: [README.md](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/blob/main/README.md).

Mandanten für Anwendungen mit [Laravel for Rust](https://laravel.com/rust/docs): Jeder Mandant hat eine eigene PostgreSQL-Datenbank, und eine Anfrage läuft als der Mandant, dessen Host sie aufruft, unter einer Subdomain oder unter der eigenen Domain des Kunden.

**Frühe Version.** Dieses Paket ist jung, seine API kann sich bis 1.0 noch ändern. Die Versionen folgen semver: Eine Änderung, die bestehenden Code bricht, kommt mit einer neuen Minor-Version (0.x) und einem Eintrag in CHANGELOG.md. Sicherheitslücken bitte vertraulich melden, wie in [SECURITY.md](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/blob/main/SECURITY.md) beschrieben.

```rust
use laravel_rust_multi_tenant::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
```

- **Eine Datenbank je Mandant, nirgends `tenant_id`.** Modelle, Migrationen und alle Pakete bleiben, wie sie für einen Kunden sind. Eine Anfrage an den Host eines Mandanten läuft in `db::using_connection`: Jede Abfrage, die Sitzung, der Cache und die Queue gehen in seine Datenbank.
- **Eine Rolle je Mandant.** Die Verbindung eines Mandanten meldet sich mit einer Rolle an, die seine eigene Datenbank öffnen darf und die keines anderen Mandanten: Eine Abfrage, die am Scope vorbeiginge, könnte trotzdem keinen anderen Mandanten lesen. Auch die zentrale Datenbank bleibt ihr verschlossen, sobald der Server wie in 4. eingerichtet ist.
- **Am Host erkannt, vor allem anderen geprüft.** Die eigenen Hosts der Anwendung laufen als niemand, ein verifizierter Host eines Mandanten als dieser Mandant, jeder andere Host antwortet `404`, bevor irgendetwas eine URL daraus baut. Ein gesperrter Mandant antwortet `503`.
- **Verweigert, was geteilt wäre.** Sitzung, Cache, Queue, Feature- oder Workflow-Speicher im Speicher, in Dateien, im Cookie, auf Redis oder fest an eine eigene Verbindung gebunden wären allen Mandanten gemeinsam, ebenso fehlgeschlagene Jobs und Batches auf eigener Verbindung, ein Sitzungs-Cookie für eine Eltern-Domain und Broadcasting, dessen Kanalnamen sich in jedem Mandanten wiederholen. Mit keinem davon startet die Anwendung, und auch nicht mit einer zentralen URL, deren Query einen Benutzer, ein Passwort, eine Datenbank oder Optionen nennt: Sie würde die Rolle des Mandanten überschreiben.
- **Eine Abfrage je Anfrage.** Den Mandanten zu finden ist eine Abfrage in der zentralen Datenbank; der Pool eines Mandanten öffnet sich mit seiner ersten Abfrage und schließt seine Verbindungen nach einer Minute ohne.

## Voraussetzungen

- Laravel for Rust 0.4 mit PostgreSQL. `DATABASE_URL` nennt die zentrale Datenbank, als URL mit dem Schema `postgres`.
- Sitzung, Standard-Cache, Standard-Queue (oder `sync`), Feature-Speicher und Standard-Workflow-Speicher auf der Datenbank, keiner auf einer eigenen Verbindung; `SESSION_DOMAIN` nicht gesetzt; Broadcasting `log` oder aus.
- Zum Anlegen von Mandanten eine Rolle, die Datenbanken und Rollen anlegen darf, kein Superuser (siehe 4.).

## 1. Installieren

```shell
cargo add laravel-rust-multi-tenant
```

## 2. Provider registrieren

```rust
// src/app.rs
.with_providers(|providers| {
    providers.add(TenancyServiceProvider::new());
})
```

- `central_hosts([...])`: die Hosts der Anwendung selbst, die als niemand laufen. Ohne Angabe der Host aus `APP_URL`.
- `pool_size(n)`: höchstens so viele offene Verbindungen je Mandant; ohne Angabe 3.

Der Provider ersetzt die Host-Prüfung des Frameworks (`TrustHosts`, siehe [Lücken im Framework](#lücken-im-framework)) durch seine eigene Middleware am Anfang der globalen Middleware, damit ein unbekannter Host abgewiesen wird, bevor CORS oder sonst etwas antwortet. Globale Middleware deiner Anwendung läuft im Scope des Mandanten, außer sie wird vorangestellt: dann läuft sie, bevor der Mandant bekannt ist.

### Fehlerseiten in der Sprache des Besuchers

Den Mandanten findet die erste globale Middleware, ein unbekannter Host (`404`) oder ein gesperrter Mandant (`503`) wird also abgewiesen, bevor die Sprach-Middleware der Anwendung läuft. Die Seite dieser Abweisung, `errors/404.html` oder `errors/503.html`, rendert das Framework nach aller Middleware, außerhalb jeder Sprache, und sie zeigt die bloßen Schlüssel ihrer Texte. Stelle eine Middleware voran, die die Abweisung selbst rendert, in der Sprache des Besuchers, etwa mit laravel-rust-localization:

```rust
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel_rust_localization::{Detector, Scope, Translator};

/// The refusal of a host, rendered in the visitor's language.
#[middleware]
async fn refusals_in_the_visitors_language(request: Request, next: Next) -> laravel::Result<Response> {
    let translator = laravel::resolve::<Translator>().await?;
    let detector = laravel::resolve::<Detector>().await?;
    let scope = Scope::new((*translator).clone(), detector.detect(&request).locale)
        .with_supported(detector.supported().to_vec());
    let page = !request.expects_json();
    let response = next.run(request).await;

    let status = response.status();
    let page_name = match status {
        StatusCode::NOT_FOUND => "errors.404",
        StatusCode::SERVICE_UNAVAILABLE => "errors.503",
        _ => return Ok(response),
    };
    if !page || response.headers().contains_key("content-type") {
        return Ok(response);
    }

    Ok(scope.run(async move { (status, view(page_name, ())).into_response() }).await)
}

// In `with_middleware`, which runs after the providers: before the package's check.
middleware.prepend(refusals_in_the_visitors_language);
```

`with_middleware` der Anwendung läuft nach den Providern, `prepend` dort setzt sie also vor die Prüfung des Pakets. Eine Abweisung kommt bei ihr noch ungerendert an, ohne `Content-Type`; eine Seite, die eine Route gerendert hat, trägt einen und geht durch. Ein JSON-Client behält die Antwort des Frameworks. Die Middleware läuft für jeden Host, auch einen, an dem kein Mandant antwortet, und liest deshalb keine Datenbank.

## 3. Migrieren

```shell
laravel migrate
```

Die zentrale Datenbank bekommt `tenants` und `tenant_domains` neben deinen eigenen Tabellen.

## 4. Ein Mandant

```sh
laravel tenants:create acme --name "Acme GmbH" --admin chefin@acme.example
```

Das legt den Mandanten `acme` an, erreichbar unter `acme.<Host aus APP_URL>`, in dieser Reihenfolge:

1. seine Zeile und seine Subdomain, verifiziert und primär, in der zentralen Datenbank, noch `provisioning`: sein Host antwortet `404`, und kein Befehl sieht ihn an;
2. eine Rolle `<zentrale Datenbank>_acme`, die sich anmelden darf und sonst nichts, mit einem Passwort aus 32 Zufallszeichen, verschlüsselt in der Zeile und an PostgreSQL nur als SCRAM-Verifier gegeben;
3. eine Datenbank gleichen Namens, die der Rolle gehört und allen anderen verschlossen ist (`REVOKE CONNECT, TEMPORARY … FROM PUBLIC`);
4. die Migrationen der Anwendung, im Prozess des Mandanten;
5. der Einrichtungsbefehl der Anwendung, wenn sie einen nennt, im Prozess des Mandanten;
6. der Status `active`.

Scheitert ein Schritt, wird wieder gelöscht, was dieser Lauf angelegt hat, und die Meldung nennt den Schritt; was ein Lauf nicht angelegt hat, bleibt unberührt. Die Schritte laufen in einer eigenen Aufgabe: Ein Aufrufer, der nicht mehr wartet, etwa ein Job nach seiner Zeitgrenze, hält sie nicht auf halbem Weg an, und zwei Läufe für einen Mandanten überschneiden sich nie. Ein beendeter Prozess hält sie an: Sein Mandant bleibt auf `provisioning`, ein neues `tenants:create` für ihn sagt das, und `tenants:discard` löscht ihn. Ein Lauf hält für seine Sperre eine Verbindung des zentralen Pools und braucht eine zweite; der Pool braucht also mindestens zwei (`DB_MAX_CONNECTIONS`). Die Sperre ist eine Transaktion, die den ganzen Lauf offen bleibt, Migrationen und Setup-Befehl eingeschlossen: Die zentrale Verbindung geht direkt zu PostgreSQL, nicht über PgBouncer im Transaktionsmodus, und die Rolle der Anwendung hat kein `idle_in_transaction_session_timeout`, das ein Lauf überdauern könnte. Der Slug ist ein DNS-Label aus 1 bis 30 Zeichen, a bis z, 0 bis 9 und `-`, und der Name der Datenbank muss in die 63 Byte von PostgreSQL passen; `www`, `admin`, `api`, die üblichen Labels für Mail- und Nameserver und das erste Label jedes zentralen Hosts sind vergeben. Slug, Datenbank und Rolle ändern sich nie; das erzwingt die Tabelle.

Rollen und Datenbanken anzulegen braucht Rechte, die die Anwendung nicht haben darf, während sie Anfragen beantwortet. Sie kommen mit einer eigenen Verbindung, auf dem Server der zentralen Verbindung, die nur die Konsole und ein eigener Worker für die Queue `tenancy` bekommen (siehe 6.):

```sql
CREATE ROLE tenancy_provisioner LOGIN CREATEDB CREATEROLE PASSWORD '...';
```

```sh
TENANCY_PROVISION_DATABASE_URL=postgres://tenancy_provisioner:...@db.example.com/app
```

Kein Superuser, aber verwahre ihre URL so geheim wie die eines Superusers: Ab PostgreSQL 16 behält eine Rolle mit `CREATEROLE` die `ADMIN OPTION` auf jede Rolle, die sie angelegt hat, und nur ein Superuser kann sie ihr nehmen. Die Provisionierungsrolle braucht sie, um wegzuräumen, was ein gescheiterter Lauf angelegt hat, und damit kann sie die Rolle jedes Mandanten wieder übernehmen oder ihr ein neues Passwort geben, also jede Mandanten-Datenbank öffnen. Sie gibt die Rolle eines Mandanten nach dem Anlegen seiner Datenbank wieder ab; das verhindert nur, dass sie eine aus Versehen öffnet. Gib die Variable nur den Prozessen, die Mandanten anlegen, in ihre Umgebung, nie in die `.env` der Anwendung: Diese Datei liest jeder Prozess der Anwendung, auch ein Webserver oder der Worker eines Mandanten. Der Prozess eines Mandanten startet ohne die Variable und verweigert den Start, wenn er sie trotzdem sieht, aus seiner Umgebung oder aus der `.env`.

Eine Rolle kann jede Datenbank öffnen, deren `CONNECT` noch bei `PUBLIC` liegt, wie PostgreSQL es auf einem neuen Server lässt. `create` legt keinen Mandanten an, solange die zentrale Datenbank, `postgres` oder `template1` so offen ist: Schließe sie vorher, und jede andere Datenbank auf dem Server, die Mandanten nicht öffnen sollen, nachdem die Rollen, die sie nutzen, `CONNECT` bekommen haben:

```sql
GRANT CONNECT ON DATABASE app TO app, tenancy_provisioner;
REVOKE CONNECT, TEMPORARY ON DATABASE app, postgres, template1 FROM PUBLIC;
```

```rust
TenancyServiceProvider::new()
    .subdomains_of("example.com")       // acme.example.com statt einer Subdomain des Hosts aus APP_URL
    .reserved(["billing", "status"])    // weitere Labels, die kein Mandant bekommt
    .setup_command("tenant:setup")      // läuft im Prozess des neuen Mandanten, mit --admin <E-Mail>
```

Der Einrichtungsbefehl gehört der Anwendung: Im Prozess des Mandanten kann er das Konto des ersten Administrators ohne Passwort anlegen und ihm den Link zum ersten Passwort schicken, der dann auf den eigenen Host des Mandanten zeigt. Ohne Einrichtungsbefehl wird `--admin` abgelehnt. Eine Seite, die nicht warten soll, ruft `create_queued(NewTenant::new("acme", "Acme GmbH").admin(email))` auf: Zeile und Subdomain kommen sofort, noch `provisioning`, der Rest im Job `ProvisionTenant` auf der Queue `tenancy`, die bis zu 30 Minuten darauf wartet. Schlägt ein Lauf des Jobs fehl, bleibt die Zeile, mit dem Grund in `Tenant::failure`, bis `tenants:discard` oder die Konsole sie entfernt.

| Befehl | Tut |
| --- | --- |
| `tenants:create <slug> --name <Name> [--admin <E-Mail>]` | Legt einen Mandanten an, wie oben; gibt seinen Host aus, nie sein Passwort |
| `tenants:list` | Id, Slug, Name, Status, primärer Host und Datenbank jedes Mandanten, auch eines, das auf `provisioning` steht |
| `tenants:discard <slug>` | Löscht einen Mandanten, der auf `provisioning` stehen blieb: seine Datenbank, wenn sie seiner Rolle gehört, seine Rolle und seine Zeile |
| `tenants:suspend <slug>` / `tenants:activate <slug>` | Seine Hosts antworten `503`, und kein Worker oder Planer läuft für ihn / er antwortet wieder |
| `tenants:delete <slug>` | Sichert die Datenbank eines gesperrten Mandanten, löscht sie dann mit Rolle und Zeilen (siehe 6.) |

## 5. Eigene Domain eines Kunden

```sh
laravel tenants:domains:add acme shop.acme.example
```

Die Domain antwortet erst, wenn ihr DNS zeigt, dass sie dem Kunden gehört: Der Befehl gibt einen TXT-Eintrag aus, `_tenancy.shop.acme.example` mit einem Token aus 32 Zufallszeichen, der neben den CNAME- oder A-Eintrag auf die Anwendung kommt. Bis der Eintrag zu sehen ist, antwortet der Host mit `404`, und der Webserver bekommt kein Zertifikat für ihn. Ein Name außerhalb von ASCII wird in Punycode gespeichert; abgelehnt werden eine IP-Adresse, ein Name mit Port, ein Host der Anwendung selbst, ein Name unter den Subdomains der Mandanten und ein Host, den schon ein Mandant nachgewiesen hat.

Bis zum Nachweis ist eine hinzugefügte Domain nur ein Anspruch. Mehrere Mandanten dürfen denselben Host beanspruchen, jeder mit eigenem Token; ein Anspruch, den niemand nachweist, sperrt also niemanden aus: Der erste Mandant, dessen Eintrag zu sehen ist, bekommt den Host, und die übrigen Ansprüche darauf fallen weg. Ein nie nachgewiesener Anspruch fällt nach 72 Stunden weg; wird die Domain erneut hinzugefügt, bekommt sie ein neues Token. Es zählen nur TXT-Einträge von `_tenancy.<host>` oder des Namens, auf den sein CNAME führt; DNSSEC wird nicht geprüft, dem Resolver des Systems wird vertraut.

`tenants:domains:check` sieht im DNS der fälligen Domains nach. Der Provider plant ihn jede Minute im zentralen Planer ein, dem `schedule:work` der Anwendung, und jeder Lauf prüft nur, was fällig ist; die Planer der Mandanten führen ihn nicht aus.

| Domain | Geprüft | Dann |
| --- | --- | --- |
| beansprucht, noch nicht nachgewiesen | alle 10 Minuten | fällt nach 72 Stunden weg |
| nachgewiesen | einmal am Tag erneut | – |
| nachgewiesen, Eintrag fehlt | einmal am Tag erneut | antwortet noch 7 Tage; danach nicht mehr, und war sie primär, ist es wieder die Subdomain des Mandanten |
| ausgesetzt | einmal am Tag erneut | antwortet wieder, wenn ihr Eintrag binnen weiterer 7 Tage zu sehen ist; danach fällt sie weg |

Eine ausgesetzte Domain wird an die Fehlerbehandlung der Anwendung gemeldet, und mit dem Ereignis `DomainLapsed` kann die Anwendung den Mandanten benachrichtigen. Zeigt sich ihr Eintrag binnen 7 Tagen wieder, antwortet die Domain wieder, wird aber nicht von selbst wieder primär. Ein Nameserver, der keine Antwort gibt (Zeitüberschreitung, `SERVFAIL`), ändert nichts; ein DNS-Ausfall nimmt also nie eine Domain weg. Die Prüfungen fragen die Nameserver des Systems, höchstens 8 zugleich, und merken sich nichts von einem Lauf zum nächsten. Den Rhythmus legt der Provider fest:

```rust
TenancyServiceProvider::new()
    .domain_checks(
        DomainChecks::new()
            .new_every(Duration::from_mins(10))       // eine neue Domain, bis ihr Eintrag zu sehen ist
            .new_for(Duration::from_hours(72))        // wie lange ein Anspruch auf seinen Nachweis warten darf
            .recheck_every(Duration::from_hours(24))  // eine nachgewiesene
            .lapse_after(Duration::from_hours(7 * 24)),
    )
    .nameservers(["10.0.0.53:53".parse()?])           // statt der des Systems, etwa bei Split-DNS
```

Ein Mandant antwortet an einem primären Host: Eine Anfrage an jeden anderen Host des Mandanten, seine Subdomain eingeschlossen, antwortet mit `308` auf denselben Pfad samt Query dort, bevor die Sitzung oder sonst etwas sie liest; Methode und Körper bleiben. Das Ziel kommt aus der Datenbank, nie aus dem Host der Anfrage.

| Befehl | Macht |
| --- | --- |
| `tenants:domains <slug>` | Die Hosts des Mandanten: welcher primär ist, ob jeder antwortet, und der TXT-Eintrag, den jede Kundendomain braucht |
| `tenants:domains:add <slug> <host>` | Fügt eine Kundendomain hinzu und gibt ihren TXT-Eintrag aus |
| `tenants:domains:primary <host>` | Macht eine nachgewiesene Domain zum primären Host |
| `tenants:domains:remove <host> [--tenant <slug>]` | Entfernt eine Kundendomain, die nicht primär ist; `--tenant` sagt, wessen Anspruch, wenn mehrere Mandanten sie beanspruchen |
| `tenants:domains:check [--host <host>]` | Lässt die Ansprüche fallen, deren Zeit um ist, und prüft die fälligen Domains, oder jetzt jeden Anspruch auf diese eine |

### Zertifikate auf Abruf

Ein Webserver, der Zertifikate holt, wenn ein Host zum ersten Mal aufgerufen wird, wie Caddy mit `on_demand_tls`, fragt vorher die Anwendung: `GET /tenancy/tls-ask?domain=<host>` antwortet `200` für einen Host der Anwendung selbst und einen nachgewiesenen Host eines aktiven Mandanten, und `404` für jeden anderen Namen. Caddy holt dann nur Zertifikate für Hosts, die antworten:

```caddy
{
	on_demand_tls {
		ask http://127.0.0.1:8000/tenancy/tls-ask
	}
}
```

Die Anwendung beantwortet die Frage nur, wenn der Webserver selbst fragt: an eine Loopback-Adresse, von einer Loopback-Adresse, ohne Forwarded-Header. Von überall sonst antwortet der Pfad `404` wie ein unbekannter. Das Framework verwirft die Forwarded-Header eines Proxys, dem es nicht vertraut; die Anwendung muss ihrem Webserver auf derselben Maschine also vertrauen (`TRUSTED_PROXIES` mit `127.0.0.1` und `::1`), wie sie es ohnehin tut, um die Adressen ihrer Besucher zu kennen. Ein eigener Host der Anwendung und der eines aktiven Mandanten werden jedes Mal beantwortet. Nur die abgelehnten Namen zählen: Über 20 davon je Sekunde in einem Prozess der Anwendung (`.tls_asks_per_second(n)`) antwortet sie `429`, was Caddy als Nein nimmt. Bis dahin kostet jeder Name eine Abfrage des Hosts; darüber wird kein Name mehr einzeln nachgesehen: Die Anwendung liest die Hosts, die antworten, einmal je Sekunde und sucht den Namen darin. Während eine Frage sie liest, wird ein Host, der unter den zuletzt gelesenen ist, sofort beantwortet, und jeder andere Name wartet auf dieses Lesen, bis zu einer Sekunde, statt die Hosts selbst noch einmal zu lesen; wer dann noch wartet, bekommt `429`. Ein inzwischen gesperrter Mandant kann also noch ein Zertifikat bekommen, bis dieses Lesen endet, höchstens eine Sekunde nach seinem Beginn plus seiner Dauer; das öffnet nichts, denn jede Anfrage an seinen Host wird geprüft, wenn sie kommt. Nur in der ersten Flut nach dem Start des Prozesses, während eine langsam antwortende Datenbank die Hosts zum ersten Mal liest, kann auch der Host eines aktiven Mandanten abgewiesen werden; Caddy fragt beim nächsten Handshake wieder. Wer am Webserver erfundene Namen durchprobiert, hält also kein Zertifikat eines Mandanten auf und kostet die Datenbank eine Abfrage je Sekunde, und ein Host, der eben erst antwortet, ist nach einer Sekunde bekannt. `ask` ist eine globale Option von Caddy: Auf einem Server kann eine Anwendung mit Mandanten ihre Zertifikate auf Abruf holen.

## 6. Einen Mandanten löschen, und der Worker, der sie anlegt und löscht

```sh
laravel tenants:suspend acme
laravel tenants:delete acme        # fragt noch einmal nach dem Kürzel
```

Gelöscht wird nur ein gesperrter Mandant, und erst, wenn sein Kürzel noch einmal eingegeben ist. Sein Status wird `deleting`, seine Hosts antworten `404`, und dann, der Reihe nach: Seine Datenbank wird mit `pg_dump --format=custom` nach `storage/app/tenants/deleted/<slug>-<zeit>.dump` gesichert (`TenancyServiceProvider::keep_deleted_in` nennt einen anderen Ordner; ein relativer liegt unter dem Basispfad der Anwendung), dann wird die Datenbank mit ihrer Rolle gelöscht, dann seine Zeilen. Der Ordner gehört dem Paket: Er wird bei jeder Sicherung auf `0700` gesetzt, auch wenn es ihn schon gab, sodass nur der Benutzer der Anwendung ihn öffnen darf; leg nichts anderes darin ab. Jede Sicherung ist `0600`, wird unter einem versteckten Namen geschrieben (`.<slug>-<zeit>.<pid>.dump.tmp`) und erst benannt, wenn sie ganz ist; eine weitere Sicherung desselben Kürzels in derselben Sekunde heißt `<slug>-<zeit>-2.dump`. Das Paket löscht dort keine Datei außer der versteckten seines eigenen Laufs; eine, die ein abgebrochener Lauf zurückließ, entfernst du selbst. Scheitert die Sicherung, wird nichts gelöscht: Der Mandant ist wieder gesperrt, mit dem Grund in `Tenant::failure`. Eine Sicherung stellt `pg_restore --create` wieder her; alte Sicherungen entfernen, wie es die Backups erlauben. `pg_dump` muss im `PATH` liegen, in der Hauptversion des Servers oder neuer.

Was die Anwendung außerhalb der Datenbank von einem Mandanten aufbewahrt, etwa seine Dateien, kennt das Paket nicht. Sind Datenbank und Rolle gelöscht, und bevor die Zeilen gehen, löst es `TenantDeleted { tenant_id, slug }` aus; ein Listener entfernt den Rest, am besten, indem er einen Job einreiht:

```rust
#[listener]
async fn delete_its_files(deleted: Event<TenantDeleted>) -> laravel::Result<()> {
    DeleteTenantFiles { tenant_id: deleted.tenant_id }.dispatch().await?;
    Ok(())
}
```

Scheitert ein Listener, bleibt der Mandant `deleting`, mit dem Grund in `Tenant::failure`, und erneutes Löschen löst das Ereignis erneut aus: Ein Listener darf beim zweiten Mal keinen Schaden anrichten, so wie das Löschen eines schon fehlenden Ordners keinen anrichtet. Das Ereignis kommt, wo das Löschen läuft, auf dem Worker der Queue `tenancy` unten; ein Job erledigt die Arbeit also auf der eigenen Queue der Anwendung.

Anlegen und Löschen von einer Seite aus laufen in den Jobs `ProvisionTenant`, `DeleteTenant` und `DiscardTenant` auf der Queue `tenancy` (`QUEUE`). Sie bekommt einen eigenen Worker, außer der Konsole den einzigen Prozess mit `TENANCY_PROVISION_DATABASE_URL`:

```sh
TENANCY_PROVISION_DATABASE_URL=... laravel queue:work --queue tenancy
```

Die anderen Worker der Anwendung lassen diese Queue in Ruhe, und dieser bedient keine andere: Ein Job eines Mandanten läuft nie dort, wo die Provisioning-URL ist. Ein Prozess, der die URL hält, macht sich beim Booten nicht dumpbar (`PR_SET_DUMPABLE`), sodass kein Prozess desselben Benutzers seine Umgebung aus `/proc/<pid>/environ` lesen kann; ein Programm, das er startet, ist wieder lesbar, darum bekommt keines die URL: Der Prozess eines Mandanten startet ohne sie, und `pg_dump`, das einen Mandanten vor dem Löschen sichert, mit nichts von der Umgebung außer `PATH`, `HOME` und der Sprache; den Worker als Dienst in einem eigenen PID-Namensraum laufen lassen (systemds `PrivatePIDs=yes`), damit die anderen Prozesse der Anwendung ihn nicht einmal sehen.

## 7. Die Konsole

Seiten und MCP-Werkzeuge, um die Mandanten zu betreuen: sie auflisten und finden, einen anlegen, sperren, aktivieren und löschen, eine Domain eines Kunden hinzufügen, belegen lassen, zur Hauptdomain machen oder entfernen, und einstellen, was die Anwendung der Konsole für einen Mandanten einstellen lässt. Jede Änderung wird der Anwendung gemeldet, etwa für ihr Änderungsprotokoll, und zwar in der Transaktion auf der zentralen Verbindung, die sie macht: Scheitert `noted`, wird die Änderung zurückgenommen und der Aufrufer bekommt den Fehler, und ein Job, den die Änderung eingereiht hat, wird nie abgeschickt. `noted` läuft in dieser Transaktion, bleibt also kurz und verschickt keine Mail; was der Änderung folgen muss, gehört in einen Job oder `db::after_commit`. Eine Einstellung liegt in der Datenbank des Mandanten, außer Reichweite dieser Transaktion: Sie wird zuerst gemeldet, und die Meldung wird zurückgenommen, wenn das Setzen scheitert.

```rust
use laravel_rust_multi_tenant::{TenantAction, TenantChange, TenantOperator, TenantSetting};

impl TenantOperator for User {
    async fn may_operate_tenants(&self) -> laravel::Result<bool> {
        Ok(self.is_super_admin)
    }

    async fn noted(&self, change: TenantChange) -> laravel::Result<()> {
        // `change.action.name()` ist `tenants.created`, `tenants.suspended` und so weiter; `TenantAction::ALL` listet sie.
        Ok(())
    }

    // Freiwillig: im Bereich des Mandanten gelesen und gesetzt, wie auf seinen eigenen Seiten.
    async fn tenant_settings(&self) -> laravel::Result<Vec<TenantSetting>> {
        Ok(vec![TenantSetting::switch("billing", "app.modules.billing", Billing::is_on().await?)])
    }
}

routing.web(|route| {
    route.prefix("/super-admin").group(laravel_rust_multi_tenant::routes::<User>);
});
```

`routes` hängt `/tenants` ein und darunter, was einen Mandanten ändert. Am Host eines Mandanten und im Prozess eines Mandanten antworten sie `404`, bevor irgendetwas anderes läuft, auch die Anmeldung; wem `may_operate_tenants` nein sagt, ebenfalls `404`, bevor seine Eingabe gelesen wird. Ein Client, der JSON verlangt, bekommt JSON. Mit dem Feature `ui` bekommt ein Browser die Seiten, gebaut aus den shadcn/ui-Komponenten der Anwendung, die `laravel multi-tenant:ui` nach `resources/js` schreibt (`assert_ui_current` in einem Test der Anwendung hält sie aktuell), und nach jeder Änderung einen Toast in `flash.toast`, dessen Text ein Schlüssel des Wortlauts des Pakets ist, Deutsch und Englisch. Anlegen und Löschen laufen auf dem Worker aus 6.; die Seiten verfolgen ihn, bis er fertig ist, und zeigen den Grund, wenn er scheiterte.

Mit dem Feature `mcp` übergibt `mcp::tools::<Holder>(area)` dieselben Aktionen als Werkzeuge an laravel-rust-mcp-access (`tenants_list`, `tenant_show`, `tenant_create`, `tenant_suspend`, `tenant_activate`, `tenant_delete`, `tenant_domain_add`, `tenant_domain_remove`, `tenant_domain_primary`, `tenant_domain_check`, `tenant_setting_change`), über dieselben Funktionen, für dieselben Menschen (`mcp::TenantHolder`): Jedes fragt `may_operate_tenants`, bevor es seine Argumente liest, und im Bereich eines Mandanten sind die Werkzeuge abgeschaltet. Es läuft auf laravel-rust-mcp-access 0.11, das einen schreibenden Aufruf erneut ausführt, wenn die Datenbank ihn wegen eines Konflikts mit einem anderen beendet: Was ein Werkzeug tut, wird in der Transaktion des Aufrufs in die zentrale Datenbank geschrieben, ein erneuter Aufruf tut also nichts doppelt, und `tenant_setting_change`, das in die Datenbank des Mandanten schreibt, setzt denselben Wert noch einmal.

## Kein Schalter zur Laufzeit

Andere Pakete dieser Reihe lassen sich im laufenden Betrieb an- und ausschalten. Dieses nicht: Eine Anwendung wird mit Mandanten gebaut oder ohne, etwa hinter einem eigenen Cargo-Feature. Mandanten im laufenden Betrieb auszuschalten würde ändern, in welche Datenbank eine Anfrage schreibt, und die Daten eines Mandanten landeten in der zentralen Datenbank.

## Als Mandant ausführen

```rust
use laravel_rust_multi_tenant::{current, run};

let users = run(&tenant, async { User::query().count().await }).await??;

if let Some(tenant) = current() {
    // eine Anfrage an einen Host des Mandanten, oder Code in `run`
}
```

`current()` nennt den Mandanten nur, solange seine Verbindung die Standardverbindung ist: Code, der den Scope verlassen hat, sieht keinen. Arbeit als ein Mandant innerhalb eines anderen kehrt an ihrem Ende zum äußeren Mandanten zurück. `run` gibt der Arbeit einen eigenen Kontext, wie ihn ein Job bekommt: Was sich der Aufrufer für seine Anfrage oder seinen Befehl gemerkt hat, etwa den Wert eines Feature-Flags oder einen `laravel::once`-Wert, sieht und ändert die Arbeit nicht, und angemeldet ist darin niemand; die Sprache des Aufrufers bleibt. Nach einem neuen Passwort verwirft `forget(tenant.id)` die Verbindung des Mandanten; die nächste Anfrage baut sie neu.

Was der ganzen Installation gehört statt einem Mandanten, etwa ein Schalter des Prozesses, in dem die Anfragen aller Mandanten laufen, fragt zuerst `is_central().await?`: `true` nur im eigenen Prozess der Anwendung, für einen ihrer eigenen Hosts. Die Konsole macht es genauso.

## Jobs, Planer und Migrationen

Die Jobs, geplanten Aufgaben und Migrationen eines Mandanten laufen in einem eigenen Prozess: der Anwendung, neu gestartet mit der Datenbank des Mandanten als `DATABASE_URL`, seinem primären Host in `APP_URL`, seinem Namen in `APP_NAME` und seiner ID in `TENANCY_TENANT`. Darin ist die Standardverbindung die des Mandanten, Links zeigen auf seinen Host, `current()` nennt ihn, und Mails tragen seinen Namen: `app_name` in einer View, und auch der Name des Absenders, außer `MAIL_FROM_NAME` nennt einen anderen als den der Anwendung. Präfix des Caches und Cookie der Sitzung bleiben die der Anwendung, ein Job sieht also, was die Anfragen des Mandanten zwischengespeichert haben. Eine Mail, die in einer Anfrage an den Host eines Mandanten sofort gesendet statt eingereiht wird, trägt weiter `APP_NAME`: Das Framework liest den Namen einmal je Prozess; die Mails an Besucher eines Mandanten also einreihen. Drei Befehle starten diese Prozesse; die ersten beiden laufen als Dienste neben `queue:work` und `schedule:work` der Anwendung, die weiter die zentrale Arbeit tun:

| Befehl | Tut |
| --- | --- |
| `tenants:work [--processes 4] [--queue high,default] [--max-time 60] [--backoff 60]` | Startet `queue:work --stop-when-empty` auf diesen Queues für jeden Mandanten mit fälligen Jobs, höchstens `--processes` zugleich, einen je Mandant; ohne `--queue` die Queue der Standard-Queue-Verbindung. Nach `--max-time` Sekunden beendet ein Worker seinen Job und macht Platz für die Mandanten, die länger warten; 0 für keine Grenze |
| `tenants:schedule [--processes 4] [--timeout 600] [--backoff 60]` | Einmal je Minute `schedule:run` für jeden aktiven Mandanten, über die ersten 50 Sekunden verteilt; ein Lauf länger als `--timeout` Sekunden wird beendet (0 für keine Grenze), und solange der Lauf eines Mandanten dauert, entfallen seine nächsten |
| `tenants:migrate [--tenant acme]` | `migrate --force` für jeden Mandanten, auch gesperrte, nacheinander; hält beim ersten Fehler an. Ein Mandant ohne verifizierten Host bekommt den der Anwendung in `APP_URL` |

Kein Prozess und keine Verbindung wartet je Mandant. Ein als Mandant eingereihter Job vermerkt die Zeit in der zentralen Zeile des Mandanten, und `tenants:work` liest diese Spalte einmal je Sekunde mit einer Abfrage. Nach jedem Prozess eines Mandanten kommt die Fälligkeit seines nächsten Jobs zurück in die Spalte; so läuft auch ein Job, den der Planer oder eine Migration des Mandanten einreiht, und einer, der beim Anlegen eines Mandanten entsteht, wie die Mail an seinen ersten Administrator. Als Netz für Jobs, die nichts vermerkt hat, sieht `tenants:work` außerdem den nächsten Job jedes Mandanten an, über eine Stunde verteilt (`--recheck`): eine Verbindung zur Datenbank eines Mandanten zugleich, einige Mandanten je Sekunde. Ein Mandant, dessen Prozess nicht startet oder scheitert oder dessen Datenbank sich nicht lesen lässt, geht an den Error-Handler der Anwendung und wird nach `--backoff` Sekunden wieder versucht, ohne Angabe einer Minute, dann nach dem Doppelten, dem Vierfachen, bis zu einer halben Stunde, bis es klappt; Jobs, die inzwischen kommen, warten darauf, und die anderen laufen weiter. Die Wartezeiten gelten, solange `tenants:work` läuft: Ein neu gestartetes, etwa per Cron mit `--stop-when-empty`, versucht einen scheiternden Mandanten mit Jobs sofort, und seine Wartezeiten beginnen wieder bei `--backoff`. `--backoff` ist mindestens 1. Ein Job im Worker hält sich an die Job-Zeitgrenze des Frameworks.

Der Prozess eines Mandanten startet nur, wenn seine Standardverbindung sich als Rolle des Mandanten an dessen Datenbank anmeldet: Eine Anwendung, die ihre Standardverbindung ohne `DATABASE_URL` baut, hält dort an, statt die Arbeit eines Mandanten zentral auszuführen. Die Prüfung läuft, wenn der Provider bootet: `TenancyServiceProvider` vor Providern registrieren, die beim Booten die Datenbank nutzen.

Verbindungen höchstens, bei `T` Mandanten mit Anfragen in der letzten Minute: `T × pool_size` für Anfragen (je 3, wenn nicht gesetzt, nach einer Minute ohne Nutzung geschlossen), dazu eine je Prozess von `tenants:work` und `tenants:schedule` und eine für den Blick auf alle Mandanten, dazu die zentralen Pools. Mit den Voreinstellungen und 30 aktiven Mandanten sind das 99 neben den zentralen Pools, etwa PostgreSQLs Standard `max_connections` von 100: vorher anheben oder PgBouncer davorsetzen.

Die Datenbank eines Mandanten bekommt die Migrationen der Anwendung, nicht die zentralen Tabellen des Pakets. Der Prozess des Mandanten liest das Passwort der Rolle aus `DATABASE_URL` in seiner Umgebung, die nur derselbe Benutzer lesen kann, wie er auch `APP_KEY` lesen kann.

## Lücken im Framework

Manches, was Mandanten brauchen, bietet Laravel for Rust 0.4 noch nicht. Das Paket überbrückt jede Lücke in einer Datei unter `src/framework_gaps/`, die sagt, was sie ersetzt, sobald das Framework es kann:

| Lücke | Überbrückung heute |
| --- | --- |
| Vertraute Hosts zur Laufzeit entscheiden | `TrustHosts` durch die Prüfung des Pakets ersetzt |
| Ein Schlüssel-Präfix je Mandant für Redis | Redis-Speicher mit Mandanten verweigert |
| Jobs laufen mit Verbindung und Host ihres Mandanten | `tenants:work` startet einen Worker je Mandant |
| Geplante Aufgaben einmal je Mandant | `tenants:schedule` startet den Planer je Mandant |
| Die URL-Basis außerhalb einer Anfrage | der Prozess eines Mandanten läuft mit seinem Host in `APP_URL` |
| Der Name der Anwendung je Bereich | der Prozess eines Mandanten läuft mit seinem Namen in `APP_NAME`; eine sofort gesendete Mail in einer Anfrage eines Mandanten trägt den der Anwendung |
| Migrationen für eine Verbindung | im Prozess eines Mandanten fehlen die zentralen Tabellen |
| Ein frischer Kontext für Arbeit in einer anderen Datenbank | `run` baut ihn über das Kern-Crate des Frameworks, das das Crate `laravel` nicht exportiert |

## Grenzen

- Dateien: Das Paket hat noch keine Platte je Mandant. Eine Platte im lokalen Dateisystem oder ein Bucket ist allen Mandanten gemeinsam; lege die Dateien jedes Mandanten unter einen eigenen Pfad.
- Einen Speicher, den die Anwendung im Code beim Namen wählt, etwa `cache::store("memory")`, prüft das Paket nicht; nur die Standards.
- Die Verbindung eines Mandanten übernimmt aus der zentralen URL nur, wie der Server sicher zu erreichen ist (`host`, `port`, `sslmode`, `sslrootcert`, `application_name`, `statement_cache_capacity`; `?host=/run/postgresql` erreicht ihn über seinen Unix-Socket), und keine der ersten Anweisungen der zentralen Verbindung (`init_sql`).
- Das Passwort der Rolle ist mit dem Schlüssel der Anwendung verschlüsselt. Nach einem neuen Schlüssel den alten in `APP_PREVIOUS_KEYS` behalten, bis jeder Mandant neu gespeichert ist.
- Nur PostgreSQL: Ein Mandant ist eine Datenbank und eine Rolle auf dem Server der zentralen Verbindung.
- `tenants:work` bedient die mit `--queue` genannten Queues der Standard-Queue-Verbindung. Ein Job auf einer anderen Queue oder Verbindung läuft in keinem Prozess eines Mandanten.
- Der Prozess eines Mandanten braucht die zentrale Verbindung als `DATABASE_URL`, nicht als getypte Optionen. Andere Verbindungen, die die Anwendung benennt, bleiben wie konfiguriert, auch im Prozess eines Mandanten.
- `Tenant::query()` selbst läuft auf der Verbindung, die dort Standard ist, wo es aufgerufen wird; `Tenant::serving`, `Tenant::find_central` und `TenantDomain::find_by_host` lesen immer die zentrale Datenbank.

## Entwickeln

- `cargo test` braucht PostgreSQL unter `DATABASE_URL` mit einem Benutzer, der Datenbanken und Rollen anlegen darf; die Tests legen je Mandant eine Datenbank und eine Rolle an und löschen sie wieder. `pg_dump` und `pg_restore` in der Hauptversion des Servers müssen im `PATH` liegen. `cargo test --all-features` prüft auch die Seiten und die MCP-Werkzeuge.
- `scripts/rust-like-ci.sh` führt den Rust-Job der CI in Docker aus, `scripts/deny-like-ci.sh` die Prüfung der Abhängigkeiten.

## Lizenz

MIT, siehe [LICENSE](LICENSE).
