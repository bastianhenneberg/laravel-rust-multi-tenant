import { usePage } from '@inertiajs/react';

type Translations = { [key: string]: string | Translations };

// The console's own wording. An application overrides any of it under the same key in the translations it shares
// with every page, and adds a language the same way.
const en = {
    'tenants.title': 'Tenants',
    'tenants.description':
        'Each tenant has its own database and its own hosts. Making and deleting one runs on the server.',
    'tenants.new': 'New tenant',
    'tenants.empty': 'No tenants.',
    'tenants.search': 'Slug or name',
    'tenants.columns.name': 'Tenant',
    'tenants.columns.status': 'Status',
    'tenants.columns.host': 'Primary host',
    'tenants.columns.created': 'Created',
    'tenants.filters.status': 'Status',
    'tenants.status.active': 'Active',
    'tenants.status.suspended': 'Suspended',
    'tenants.status.provisioning': 'Being made',
    'tenants.status.deleting': 'Being deleted',
    'tenants.failed': 'Failed',
    'tenants.none': '—',
    'tenants.back': 'Back to the tenants',
    'tenants.create.title': 'New tenant',
    'tenants.create.section': 'Tenant',
    'tenants.create.explanation':
        'The slug names its subdomain and its database and never changes. Its database is made on the server; the list shows when it is ready.',
    'tenants.create.slug': 'Slug',
    'tenants.create.slug_hint': 'a to z, 0 to 9 and -, up to 30 characters',
    'tenants.create.name': 'Name',
    'tenants.create.admin': 'First administrator (optional)',
    'tenants.create.admin_hint': 'Gets an email with a link to set a first password.',
    'tenants.create.submit': 'Make tenant',
    'tenants.create.cancel': 'Cancel',
    'tenants.show.overview': 'Overview',
    'tenants.show.overview_explanation': 'Its status and its database.',
    'tenants.show.overview_explanation_failed': 'Its status, its database and why the last work on it failed.',
    'tenants.show.slug': 'Slug',
    'tenants.show.database': 'Database',
    'tenants.show.failure': 'Why it failed',
    'tenants.show.working': 'The server is at work on it; this page updates by itself.',
    'tenants.show.domains': 'Domains',
    'tenants.show.domains_explanation':
        'Its subdomain answers at once. A customer’s own domain answers once its TXT record proves it; the server looks at the records regularly.',
    'tenants.show.subdomain': 'Subdomain',
    'tenants.show.custom': 'Own domain',
    'tenants.show.primary': 'Primary',
    'tenants.show.verified': 'Proven',
    'tenants.show.unverified': 'Not proven yet',
    'tenants.show.missing': 'Record missing since :since',
    'tenants.show.lapsed': 'Lapsed',
    'tenants.show.proof': 'TXT record: :name with the value',
    'tenants.show.copy': 'Copy',
    'tenants.show.copied': 'Copied',
    'tenants.show.make_primary': 'Make primary',
    'tenants.show.check': 'Check now',
    'tenants.show.remove': 'Remove',
    'tenants.show.remove_title': 'Remove :host?',
    'tenants.show.remove_description': 'The tenant no longer answers at this host.',
    'tenants.show.add_domain': 'Add domain',
    'tenants.show.new_host': 'Customer’s domain',
    'tenants.show.settings': 'Settings',
    'tenants.show.settings_explanation': 'What the application lets you set for this tenant.',
    'tenants.show.no_settings': 'No settings, or none while the tenant is made or deleted.',
    'tenants.show.settings_unreadable':
        "The tenant's settings can't be read right now: its database doesn't answer. Everything else here works.",
    'tenants.show.state': 'Status',
    'tenants.show.state_explanation':
        'A suspended tenant answers 503 and keeps its data. Only a suspended tenant can be deleted: its database is dumped on the server first.',
    'tenants.show.suspend': 'Suspend',
    'tenants.show.suspend_title': 'Suspend :name?',
    'tenants.show.suspend_description': 'Its hosts answer 503 until it is activated again. Nothing is deleted.',
    'tenants.show.activate': 'Activate',
    'tenants.show.delete': 'Delete',
    'tenants.show.discard': 'Remove what is left',
    'tenants.show.delete_title': 'Delete :name?',
    'tenants.show.delete_description':
        'Its database is dumped on the server, then dropped with its role and its rows. This can’t be undone here.',
    'tenants.show.discard_description': 'What the failed making left is removed, so the slug can be used again.',
    'tenants.show.confirmation': 'Type :slug to confirm',
    'tenants.show.cancel': 'Cancel',
    'tenants.settings.on': 'On',
    'tenants.settings.off': 'Off',
    'tenants.refused.slug_length': 'The slug needs 1 to 30 characters.',
    'tenants.refused.slug_characters': 'The slug may hold only a to z, 0 to 9 and -.',
    'tenants.refused.slug_hyphens':
        'The slug can’t start or end with -, or have -- as its third and fourth characters.',
    'tenants.refused.slug_reserved': 'This slug is reserved.',
    'tenants.refused.slug_too_long': 'This slug makes the database’s name too long: choose a shorter one.',
    'tenants.refused.slug_taken': 'A tenant with this slug exists already.',
    'tenants.refused.slug_half_made': 'A failed making left a tenant with this slug: remove what is left of it first.',
    'tenants.refused.name_length': 'The name needs 1 to 255 characters.',
    'tenants.refused.name_characters':
        'The name can’t hold characters that aren’t shown as text, such as control characters, line breaks or ones that turn the direction of the text.',
    'tenants.refused.admin_address': 'This isn’t an email address.',
    'tenants.refused.host_name': 'This is no host name, as in shop.example.com.',
    'tenants.refused.host_address': 'This is an IP address, not a host name.',
    'tenants.refused.host_central': 'This is one of the application’s own hosts.',
    'tenants.refused.host_subdomain': 'This is under the tenants’ subdomains, which only a new tenant gets.',
    'tenants.refused.host_taken': 'This domain belongs to a tenant already.',
    'tenants.refused.host_claimed': 'The tenant has this domain already.',
    'tenants.refused.confirmation': 'Type the tenant’s slug exactly.',
};

export type MessageKey = keyof typeof en;

const de: Record<MessageKey, string> = {
    'tenants.title': 'Mandanten',
    'tenants.description':
        'Jeder Mandant hat eine eigene Datenbank und eigene Hosts. Anlegen und Löschen laufen auf dem Server.',
    'tenants.new': 'Neuer Mandant',
    'tenants.empty': 'Keine Mandanten.',
    'tenants.search': 'Kürzel oder Name',
    'tenants.columns.name': 'Mandant',
    'tenants.columns.status': 'Status',
    'tenants.columns.host': 'Haupthost',
    'tenants.columns.created': 'Angelegt',
    'tenants.filters.status': 'Status',
    'tenants.status.active': 'Aktiv',
    'tenants.status.suspended': 'Gesperrt',
    'tenants.status.provisioning': 'Wird angelegt',
    'tenants.status.deleting': 'Wird gelöscht',
    'tenants.failed': 'Fehlgeschlagen',
    'tenants.none': '—',
    'tenants.back': 'Zurück zu den Mandanten',
    'tenants.create.title': 'Neuer Mandant',
    'tenants.create.section': 'Mandant',
    'tenants.create.explanation':
        'Das Kürzel benennt Subdomain und Datenbank und bleibt für immer. Die Datenbank entsteht auf dem Server; die Liste zeigt, wann er bereit ist.',
    'tenants.create.slug': 'Kürzel',
    'tenants.create.slug_hint': 'a bis z, 0 bis 9 und -, bis zu 30 Zeichen',
    'tenants.create.name': 'Name',
    'tenants.create.admin': 'Erste Administratorin oder erster Administrator (optional)',
    'tenants.create.admin_hint': 'Bekommt eine E-Mail mit einem Link zum ersten Passwort.',
    'tenants.create.submit': 'Mandant anlegen',
    'tenants.create.cancel': 'Abbrechen',
    'tenants.show.overview': 'Überblick',
    'tenants.show.overview_explanation': 'Status und Datenbank.',
    'tenants.show.overview_explanation_failed': 'Status, Datenbank und warum die letzte Arbeit daran fehlschlug.',
    'tenants.show.slug': 'Kürzel',
    'tenants.show.database': 'Datenbank',
    'tenants.show.failure': 'Warum es fehlschlug',
    'tenants.show.working': 'Der Server arbeitet daran; diese Seite aktualisiert sich selbst.',
    'tenants.show.domains': 'Domains',
    'tenants.show.domains_explanation':
        'Die Subdomain antwortet sofort. Eine eigene Domain des Kunden antwortet, sobald ihr TXT-Eintrag sie belegt; der Server prüft die Einträge regelmäßig.',
    'tenants.show.subdomain': 'Subdomain',
    'tenants.show.custom': 'Eigene Domain',
    'tenants.show.primary': 'Haupt',
    'tenants.show.verified': 'Belegt',
    'tenants.show.unverified': 'Noch nicht belegt',
    'tenants.show.missing': 'Eintrag fehlt seit :since',
    'tenants.show.lapsed': 'Verfallen',
    'tenants.show.proof': 'TXT-Eintrag: :name mit dem Wert',
    'tenants.show.copy': 'Kopieren',
    'tenants.show.copied': 'Kopiert',
    'tenants.show.make_primary': 'Zur Hauptdomain machen',
    'tenants.show.check': 'Jetzt prüfen',
    'tenants.show.remove': 'Entfernen',
    'tenants.show.remove_title': ':host entfernen?',
    'tenants.show.remove_description': 'Der Mandant antwortet unter diesem Host nicht mehr.',
    'tenants.show.add_domain': 'Domain hinzufügen',
    'tenants.show.new_host': 'Domain des Kunden',
    'tenants.show.settings': 'Einstellungen',
    'tenants.show.settings_explanation': 'Was die Anwendung für diesen Mandanten einstellen lässt.',
    'tenants.show.no_settings': 'Keine Einstellungen, oder keine, solange der Mandant angelegt oder gelöscht wird.',
    'tenants.show.settings_unreadable':
        'Die Einstellungen des Mandanten lassen sich gerade nicht lesen: Seine Datenbank antwortet nicht. Alles andere hier funktioniert.',
    'tenants.show.state': 'Status',
    'tenants.show.state_explanation':
        'Ein gesperrter Mandant antwortet mit 503 und behält seine Daten. Nur ein gesperrter Mandant lässt sich löschen: Seine Datenbank wird vorher auf dem Server gesichert.',
    'tenants.show.suspend': 'Sperren',
    'tenants.show.suspend_title': ':name sperren?',
    'tenants.show.suspend_description':
        'Seine Hosts antworten mit 503, bis er wieder aktiviert wird. Nichts wird gelöscht.',
    'tenants.show.activate': 'Aktivieren',
    'tenants.show.delete': 'Löschen',
    'tenants.show.discard': 'Reste entfernen',
    'tenants.show.delete_title': ':name löschen?',
    'tenants.show.delete_description':
        'Seine Datenbank wird auf dem Server gesichert, dann mit Rolle und Zeilen gelöscht. Das lässt sich hier nicht rückgängig machen.',
    'tenants.show.discard_description':
        'Was das fehlgeschlagene Anlegen übrig ließ, wird entfernt, damit das Kürzel wieder frei ist.',
    'tenants.show.confirmation': 'Zur Bestätigung :slug eingeben',
    'tenants.show.cancel': 'Abbrechen',
    'tenants.settings.on': 'An',
    'tenants.settings.off': 'Aus',
    'tenants.refused.slug_length': 'Das Kürzel braucht 1 bis 30 Zeichen.',
    'tenants.refused.slug_characters': 'Das Kürzel darf nur a bis z, 0 bis 9 und - enthalten.',
    'tenants.refused.slug_hyphens':
        'Das Kürzel darf nicht mit - beginnen oder enden und nicht -- an dritter und vierter Stelle haben.',
    'tenants.refused.slug_reserved': 'Dieses Kürzel ist reserviert.',
    'tenants.refused.slug_too_long': 'Mit diesem Kürzel wird der Name der Datenbank zu lang: Wähle ein kürzeres.',
    'tenants.refused.slug_taken': 'Ein Mandant mit diesem Kürzel existiert schon.',
    'tenants.refused.slug_half_made':
        'Ein fehlgeschlagenes Anlegen hat einen Mandanten mit diesem Kürzel hinterlassen: Entferne zuerst seine Reste.',
    'tenants.refused.name_length': 'Der Name braucht 1 bis 255 Zeichen.',
    'tenants.refused.name_characters':
        'Der Name darf keine Zeichen enthalten, die nicht als Text erscheinen, etwa Steuerzeichen, Zeilenumbrüche oder solche, die die Schreibrichtung umkehren.',
    'tenants.refused.admin_address': 'Das ist keine E-Mail-Adresse.',
    'tenants.refused.host_name': 'Das ist kein Hostname wie shop.example.com.',
    'tenants.refused.host_address': 'Das ist eine IP-Adresse, kein Hostname.',
    'tenants.refused.host_central': 'Das ist ein eigener Host der Anwendung.',
    'tenants.refused.host_subdomain':
        'Das liegt unter den Subdomains der Mandanten, die nur ein neuer Mandant bekommt.',
    'tenants.refused.host_taken': 'Diese Domain gehört schon einem Mandanten.',
    'tenants.refused.host_claimed': 'Der Mandant hat diese Domain schon.',
    'tenants.refused.confirmation': 'Gib das Kürzel des Mandanten genau ein.',
};

export const messages: Record<string, Record<MessageKey, string>> = { en, de };

function shared(translations: Translations | undefined, key: string): string | undefined {
    let found: string | Translations | undefined = translations;

    for (const segment of key.split('.')) {
        found = typeof found === 'object' ? found[segment] : undefined;
    }

    return typeof found === 'string' ? found : undefined;
}

function isMessage(key: string): key is MessageKey {
    return Object.hasOwn(en, key);
}

export function useTranslation() {
    const { locale, translations } = usePage<{ locale?: string; translations?: Translations }>().props;
    // Laravel names locales with an underscore ("pt_BR"), BCP 47 with a hyphen ("pt-BR"): the language comes first in both.
    const language = locale?.split(/[-_]/)[0] || 'en';
    const own = Object.hasOwn(messages, language) ? messages[language] : en;
    const t = (key: MessageKey, replace: Record<string, string | number> = {}) =>
        (shared(translations, key) ?? own[key]).replace(/:(\w+)/g, (placeholder, name: string) =>
            Object.hasOwn(replace, name) ? String(replace[name]) : placeholder,
        );

    return {
        locale: language,
        t,
        /**
         * A text the server names by a key, such as a refused field's or a setting's label: the application's or the
         * console's wording of it, or the text itself when it is no key.
         */
        text: (text: string) => shared(translations, text) ?? (isMessage(text) ? t(text) : text),
    };
}
