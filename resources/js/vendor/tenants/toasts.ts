// The wording of the toasts the console flashes after a change. A toast shows on whichever page the change leads to,
// so an application loads these few texts with every page; the rest of the wording comes with the console's pages.
const en = {
    'tenants.toasts.created': 'The tenant is being made.',
    'tenants.toasts.suspended': 'Tenant suspended.',
    'tenants.toasts.activated': 'Tenant active again.',
    'tenants.toasts.deleting': 'The tenant is being deleted.',
    'tenants.toasts.discarding': 'What is left of the tenant is being removed.',
    'tenants.toasts.domain_added': 'Domain added: it answers once its record proves it.',
    'tenants.toasts.domain_removed': 'Domain removed.',
    'tenants.toasts.domain_primary': 'Primary domain changed.',
    'tenants.toasts.domain_check': 'The record is looked at shortly.',
    'tenants.toasts.setting_changed': 'Setting saved.',
    'tenants.toasts.not_possible': 'Not possible now: the tenant changed meanwhile.',
};

export type ToastKey = keyof typeof en;

const de: Record<ToastKey, string> = {
    'tenants.toasts.created': 'Der Mandant wird angelegt.',
    'tenants.toasts.suspended': 'Mandant gesperrt.',
    'tenants.toasts.activated': 'Mandant wieder aktiv.',
    'tenants.toasts.deleting': 'Der Mandant wird gelöscht.',
    'tenants.toasts.discarding': 'Die Reste des Mandanten werden entfernt.',
    'tenants.toasts.domain_added': 'Domain hinzugefügt: Sie antwortet, sobald ihr Eintrag sie belegt.',
    'tenants.toasts.domain_removed': 'Domain entfernt.',
    'tenants.toasts.domain_primary': 'Hauptdomain geändert.',
    'tenants.toasts.domain_check': 'Der Eintrag wird gleich geprüft.',
    'tenants.toasts.setting_changed': 'Einstellung gespeichert.',
    'tenants.toasts.not_possible': 'Gerade nicht möglich: Der Mandant hat sich inzwischen geändert.',
};

export const toasts: Record<string, Record<ToastKey, string>> = { en, de };
