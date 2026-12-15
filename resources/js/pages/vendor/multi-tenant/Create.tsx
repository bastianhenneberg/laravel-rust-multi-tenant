import { Link, setLayoutProps, useForm, usePage } from '@inertiajs/react';
import { type FormEvent, useEffect } from 'react';

import { Button } from '@/components/ui/button';
import { Field, FieldDescription, FieldError, FieldLabel } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { type PageProps } from '@/wayfinder/pages';

import { FormActions, FormSection, PageHeader } from '../../../vendor/multi-tenant/frame';
import { useTranslation } from '../../../vendor/multi-tenant/i18n';

export default function Create({ store, index }: PageProps<'vendor/multi-tenant/Create'>) {
    const { t, text } = useTranslation();
    const { url } = usePage();
    const form = useForm({ slug: '', name: '', admin: '' });
    const title = t('tenants.create.title');

    useEffect(() => {
        setLayoutProps({
            breadcrumbs: [
                { title: t('tenants.title'), href: index },
                { title, href: url },
            ],
        });
    }, [t, title, index, url]);

    function submit(event: FormEvent) {
        event.preventDefault();
        form.post(store);
    }

    return (
        <form onSubmit={submit} className="grid grid-cols-1 gap-6">
            <PageHeader title={title} />
            <FormSection title={t('tenants.create.section')} description={t('tenants.create.explanation')}>
                <Field data-invalid={!!form.errors.slug}>
                    <FieldLabel htmlFor="slug">{t('tenants.create.slug')}</FieldLabel>
                    <Input
                        id="slug"
                        value={form.data.slug}
                        onChange={(event) => form.setData('slug', event.target.value.toLowerCase())}
                        autoComplete="off"
                        spellCheck={false}
                        maxLength={63}
                        required
                        aria-invalid={!!form.errors.slug}
                    />
                    <FieldDescription>{t('tenants.create.slug_hint')}</FieldDescription>
                    {form.errors.slug && <FieldError>{text(form.errors.slug)}</FieldError>}
                </Field>
                <Field data-invalid={!!form.errors.name}>
                    <FieldLabel htmlFor="name">{t('tenants.create.name')}</FieldLabel>
                    <Input
                        id="name"
                        value={form.data.name}
                        onChange={(event) => form.setData('name', event.target.value)}
                        maxLength={255}
                        required
                        aria-invalid={!!form.errors.name}
                    />
                    {form.errors.name && <FieldError>{text(form.errors.name)}</FieldError>}
                </Field>
                <Field data-invalid={!!form.errors.admin}>
                    <FieldLabel htmlFor="admin">{t('tenants.create.admin')}</FieldLabel>
                    <Input
                        id="admin"
                        type="email"
                        value={form.data.admin}
                        onChange={(event) => form.setData('admin', event.target.value)}
                        autoComplete="off"
                        maxLength={254}
                        aria-invalid={!!form.errors.admin}
                    />
                    <FieldDescription>{t('tenants.create.admin_hint')}</FieldDescription>
                    {form.errors.admin && <FieldError>{text(form.errors.admin)}</FieldError>}
                </Field>
                <FormActions>
                    <Button variant="outline" asChild>
                        <Link href={index}>{t('tenants.create.cancel')}</Link>
                    </Button>
                    <Button type="submit" disabled={form.processing}>
                        {t('tenants.create.submit')}
                    </Button>
                </FormActions>
            </FormSection>
        </form>
    );
}
