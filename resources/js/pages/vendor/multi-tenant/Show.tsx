import { Link, router, setLayoutProps, useForm, usePage, usePoll } from '@inertiajs/react';
import { type FormEvent, useEffect, useState } from 'react';

import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Field, FieldError, FieldLabel } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { type PageProps, type TenantDomainShown, type TenantSettingShown } from '@/wayfinder/pages';

import {
    ConfirmDialog,
    CopyButton,
    FormActions,
    FormSection,
    moment,
    PageHeader,
    StatusBadge,
} from '../../../vendor/multi-tenant/frame';
import { useTranslation } from '../../../vendor/multi-tenant/i18n';

type Asked = { kind: 'suspend' } | { kind: 'delete' } | { kind: 'remove'; domain: TenantDomainShown; href: string };

export default function Show({ shown, urls, domain_links, index }: PageProps<'vendor/multi-tenant/Show'>) {
    const { t, text } = useTranslation();
    const { url } = usePage();
    const { tenant } = shown;
    const [asked, setAsked] = useState<Asked>();
    const [processing, setProcessing] = useState(false);
    const busy = tenant.status === 'provisioning' || tenant.status === 'deleting';
    const { start, stop } = usePoll(3000, {}, { autoStart: false });

    useEffect(() => {
        setLayoutProps({
            breadcrumbs: [
                { title: t('tenants.title'), href: index },
                { title: tenant.name, href: url },
            ],
        });
    }, [t, index, tenant.name, url]);

    // While the server makes or deletes the tenant, the page follows it, until its last work failed.
    useEffect(() => {
        if (busy && tenant.failure === null) {
            start();
        } else {
            stop();
        }

        return stop;
    }, [busy, tenant.failure, start, stop]);

    const visit = (method: 'post' | 'put' | 'delete', href: string, data = {}) =>
        router[method](href, data, {
            preserveScroll: true,
            onStart: () => setProcessing(true),
            onFinish: () => {
                setProcessing(false);
                setAsked(undefined);
            },
        });

    return (
        <div className="grid grid-cols-1 gap-6">
            <PageHeader
                title={tenant.name}
                description={<StatusBadge status={tenant.status} failed={tenant.failure !== null} />}
                actions={
                    <Button variant="outline" asChild>
                        <Link href={index}>{t('tenants.back')}</Link>
                    </Button>
                }
            />
            <FormSection
                title={t('tenants.show.overview')}
                description={t(
                    tenant.failure === null
                        ? 'tenants.show.overview_explanation'
                        : 'tenants.show.overview_explanation_failed',
                )}
            >
                <dl className="grid gap-3 text-sm sm:grid-cols-[auto_minmax(0,1fr)] sm:gap-x-6">
                    <dt className="text-muted-foreground">{t('tenants.show.slug')}</dt>
                    <dd className="font-mono wrap-anywhere">{tenant.slug}</dd>
                    <dt className="text-muted-foreground">{t('tenants.show.database')}</dt>
                    <dd className="font-mono wrap-anywhere">{shown.database}</dd>
                    {tenant.failure !== null && (
                        <>
                            <dt className="text-muted-foreground">{t('tenants.show.failure')}</dt>
                            <dd className="wrap-anywhere text-destructive">{tenant.failure}</dd>
                        </>
                    )}
                </dl>
                {busy && tenant.failure === null && (
                    <p className="text-sm text-muted-foreground" role="status">
                        {t('tenants.show.working')}
                    </p>
                )}
            </FormSection>
            <FormSection title={t('tenants.show.domains')} description={t('tenants.show.domains_explanation')}>
                <ul className="grid gap-3">
                    {shown.domains.map((domain, at) => (
                        <DomainItem
                            key={domain.id}
                            domain={domain}
                            processing={processing}
                            onPrimary={() => visit('put', `${domain_links[at]}/primary`)}
                            onCheck={() => visit('post', `${domain_links[at]}/checks`)}
                            onRemove={() => setAsked({ kind: 'remove', domain, href: domain_links[at] })}
                        />
                    ))}
                </ul>
                {!busy && <AddDomain action={urls.domains} />}
            </FormSection>
            <FormSection title={t('tenants.show.settings')} description={t('tenants.show.settings_explanation')}>
                {shown.settings === null ? (
                    <p className="text-sm text-muted-foreground">{t('tenants.show.settings_unreadable')}</p>
                ) : shown.settings.length === 0 ? (
                    <p className="text-sm text-muted-foreground">{t('tenants.show.no_settings')}</p>
                ) : (
                    shown.settings.map((setting) => (
                        <SettingField
                            key={setting.name}
                            setting={setting}
                            label={text(setting.label)}
                            choiceLabel={text}
                            disabled={processing}
                            onChange={(value) =>
                                visit('put', `${urls.settings}/${encodeURIComponent(setting.name)}`, { value })
                            }
                        />
                    ))
                )}
            </FormSection>
            <FormSection title={t('tenants.show.state')} description={t('tenants.show.state_explanation')}>
                <FormActions>
                    {tenant.status === 'active' && (
                        <Button variant="outline" onClick={() => setAsked({ kind: 'suspend' })}>
                            {t('tenants.show.suspend')}
                        </Button>
                    )}
                    {tenant.status === 'suspended' && (
                        <Button
                            variant="outline"
                            disabled={processing}
                            onClick={() => visit('delete', urls.suspension)}
                        >
                            {t('tenants.show.activate')}
                        </Button>
                    )}
                    {(tenant.status === 'suspended' ||
                        (tenant.status === 'deleting' && tenant.failure !== null) ||
                        (tenant.status === 'provisioning' && tenant.failure !== null)) && (
                        <Button variant="destructive" onClick={() => setAsked({ kind: 'delete' })}>
                            {tenant.status === 'provisioning' ? t('tenants.show.discard') : t('tenants.show.delete')}
                        </Button>
                    )}
                </FormActions>
            </FormSection>
            <ConfirmDialog
                open={asked?.kind === 'suspend'}
                title={t('tenants.show.suspend_title', { name: tenant.name })}
                description={t('tenants.show.suspend_description')}
                confirm={t('tenants.show.suspend')}
                processing={processing}
                onCancel={() => setAsked(undefined)}
                onConfirm={() => visit('post', urls.suspension)}
            />
            <ConfirmDialog
                open={asked?.kind === 'remove'}
                title={t('tenants.show.remove_title', { host: asked?.kind === 'remove' ? asked.domain.host : '' })}
                description={t('tenants.show.remove_description')}
                confirm={t('tenants.show.remove')}
                destructive
                processing={processing}
                onCancel={() => setAsked(undefined)}
                onConfirm={() => asked?.kind === 'remove' && visit('delete', asked.href)}
            />
            {asked?.kind === 'delete' && (
                <DeleteDialog
                    action={urls.show}
                    name={tenant.name}
                    slug={tenant.slug}
                    discard={tenant.status === 'provisioning'}
                    onClose={() => setAsked(undefined)}
                />
            )}
        </div>
    );
}

function DomainItem({
    domain,
    processing,
    onPrimary,
    onCheck,
    onRemove,
}: {
    domain: TenantDomainShown;
    processing: boolean;
    onPrimary: () => void;
    onCheck: () => void;
    onRemove: () => void;
}) {
    const { t, locale } = useTranslation();
    const custom = domain.kind === 'custom';

    return (
        <li className="grid gap-3 rounded-md border p-3">
            <div className="flex flex-wrap items-center gap-2">
                <span className="font-medium wrap-anywhere">{domain.host}</span>
                <Badge variant="outline">{custom ? t('tenants.show.custom') : t('tenants.show.subdomain')}</Badge>
                {domain.is_primary && <Badge>{t('tenants.show.primary')}</Badge>}
                {domain.lapsed_at !== null ? (
                    <Badge variant="destructive">{t('tenants.show.lapsed')}</Badge>
                ) : domain.verified_at !== null ? (
                    <Badge variant="secondary">{t('tenants.show.verified')}</Badge>
                ) : (
                    <Badge variant="outline">{t('tenants.show.unverified')}</Badge>
                )}
            </div>
            {domain.missing_since !== null && domain.lapsed_at === null && (
                <p className="text-sm text-destructive">
                    {t('tenants.show.missing', { since: moment(locale, domain.missing_since) })}
                </p>
            )}
            {domain.proof && (
                <div className="grid gap-2 text-sm">
                    <span className="text-muted-foreground wrap-anywhere">
                        {t('tenants.show.proof', { name: domain.proof.name })}
                    </span>
                    <div className="flex flex-wrap items-center gap-2">
                        <code className="rounded bg-muted px-2 py-1 font-mono text-xs break-all">
                            {domain.proof.value}
                        </code>
                        <CopyButton text={domain.proof.value} />
                    </div>
                </div>
            )}
            {custom && (
                <div className="flex flex-wrap gap-2">
                    {!domain.is_primary && domain.verified_at !== null && (
                        <Button size="sm" variant="outline" disabled={processing} onClick={onPrimary}>
                            {t('tenants.show.make_primary')}
                        </Button>
                    )}
                    <Button size="sm" variant="outline" disabled={processing} onClick={onCheck}>
                        {t('tenants.show.check')}
                    </Button>
                    {!domain.is_primary && (
                        <Button size="sm" variant="ghost" disabled={processing} onClick={onRemove}>
                            {t('tenants.show.remove')}
                        </Button>
                    )}
                </div>
            )}
        </li>
    );
}

function AddDomain({ action }: { action: string }) {
    const { t, text } = useTranslation();
    const form = useForm({ host: '' });

    function submit(event: FormEvent) {
        event.preventDefault();
        form.post(action, { preserveScroll: true, onSuccess: () => form.reset() });
    }

    return (
        <form onSubmit={submit} className="grid gap-3">
            <Field data-invalid={!!form.errors.host}>
                <FieldLabel htmlFor="host">{t('tenants.show.new_host')}</FieldLabel>
                <Input
                    id="host"
                    value={form.data.host}
                    onChange={(event) => form.setData('host', event.target.value)}
                    placeholder="shop.example.com"
                    autoComplete="off"
                    spellCheck={false}
                    maxLength={253}
                    required
                    aria-invalid={!!form.errors.host}
                />
                {form.errors.host && <FieldError>{text(form.errors.host)}</FieldError>}
            </Field>
            <FormActions>
                <Button type="submit" disabled={form.processing}>
                    {t('tenants.show.add_domain')}
                </Button>
            </FormActions>
        </form>
    );
}

function SettingField({
    setting,
    label,
    choiceLabel,
    disabled,
    onChange,
}: {
    setting: TenantSettingShown;
    label: string;
    choiceLabel: (label: string) => string;
    disabled: boolean;
    onChange: (value: string) => void;
}) {
    const id = `setting-${setting.name}`;

    return (
        <Field>
            <FieldLabel htmlFor={id}>{label}</FieldLabel>
            <Select value={setting.value} onValueChange={onChange} disabled={disabled}>
                <SelectTrigger id={id} className="w-full sm:w-64">
                    <SelectValue />
                </SelectTrigger>
                <SelectContent>
                    {setting.choices.map((choice) => (
                        <SelectItem key={choice.value} value={choice.value}>
                            {choiceLabel(choice.label)}
                        </SelectItem>
                    ))}
                </SelectContent>
            </Select>
        </Field>
    );
}

function DeleteDialog({
    action,
    name,
    slug,
    discard,
    onClose,
}: {
    action: string;
    name: string;
    slug: string;
    discard: boolean;
    onClose: () => void;
}) {
    const { t, text } = useTranslation();
    const form = useForm({ confirmation: '' });

    return (
        <ConfirmDialog
            open
            title={t('tenants.show.delete_title', { name })}
            description={discard ? t('tenants.show.discard_description') : t('tenants.show.delete_description')}
            confirm={discard ? t('tenants.show.discard') : t('tenants.show.delete')}
            destructive
            ready={form.data.confirmation === slug}
            processing={form.processing}
            onCancel={onClose}
            onConfirm={() => form.delete(action, { onSuccess: onClose })}
        >
            <Field data-invalid={!!form.errors.confirmation}>
                <FieldLabel htmlFor="confirmation">{t('tenants.show.confirmation', { slug })}</FieldLabel>
                <Input
                    id="confirmation"
                    value={form.data.confirmation}
                    onChange={(event) => form.setData('confirmation', event.target.value)}
                    autoComplete="off"
                    spellCheck={false}
                    aria-invalid={!!form.errors.confirmation}
                />
                {form.errors.confirmation && <FieldError>{text(form.errors.confirmation)}</FieldError>}
            </Field>
        </ConfirmDialog>
    );
}
