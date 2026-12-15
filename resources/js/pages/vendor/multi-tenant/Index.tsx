import { Link, setLayoutProps, usePage, usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

import { Button } from '@/components/ui/button';
import { type PageProps } from '@/wayfinder/pages';

import { moment, PageHeader, StatusBadge } from '../../../vendor/multi-tenant/frame';
import { type MessageKey, useTranslation } from '../../../vendor/multi-tenant/i18n';
import { useDataTable } from '../../../vendor/multi-tenant/ui';

export default function Index({ tenants, pages, query, statuses, create }: PageProps<'vendor/multi-tenant/Index'>) {
    const { t, locale } = useTranslation();
    const { url } = usePage();
    const DataTable = useDataTable();
    const title = t('tenants.title');
    // While the server makes or deletes a tenant, the list follows it.
    const busy = tenants.some((tenant) => tenant.status === 'provisioning' || tenant.status === 'deleting');
    const { start, stop } = usePoll(3000, { only: ['tenants', 'pages'] }, { autoStart: false });

    useEffect(() => {
        setLayoutProps({ breadcrumbs: [{ title, href: url }] });
    }, [title, url]);

    useEffect(() => {
        if (busy) {
            start();
        } else {
            stop();
        }

        return stop;
    }, [busy, start, stop]);

    return (
        <div className="grid grid-cols-1 gap-6">
            <PageHeader
                title={title}
                description={t('tenants.description')}
                actions={
                    <Button asChild>
                        <Link href={create}>{t('tenants.new')}</Link>
                    </Button>
                }
            />
            <DataTable
                id="tenants"
                label={title}
                rows={tenants}
                rowKey={(tenant) => tenant.id}
                empty={t('tenants.empty')}
                query={{ search: query.search, status: query.status }}
                pages={pages}
                filters={[
                    { kind: 'search', label: t('tenants.search') },
                    {
                        kind: 'select',
                        name: 'status',
                        label: t('tenants.filters.status'),
                        options: statuses.map((status) => ({
                            value: status,
                            label: t(`tenants.status.${status}` as MessageKey),
                        })),
                    },
                ]}
                columns={[
                    {
                        id: 'name',
                        header: t('tenants.columns.name'),
                        cell: (tenant) => (
                            <Link
                                href={tenant.href}
                                className="grid min-w-0 gap-0.5 underline-offset-4 hover:underline"
                            >
                                <span className="font-medium wrap-anywhere">{tenant.name}</span>
                                <span className="text-xs text-muted-foreground">{tenant.slug}</span>
                            </Link>
                        ),
                    },
                    {
                        id: 'status',
                        header: t('tenants.columns.status'),
                        cell: (tenant) => <StatusBadge status={tenant.status} failed={tenant.failure !== null} />,
                    },
                    {
                        id: 'host',
                        header: t('tenants.columns.host'),
                        cell: (tenant) => <span className="wrap-anywhere">{tenant.host ?? t('tenants.none')}</span>,
                        showFrom: 'md',
                    },
                    {
                        id: 'created',
                        header: t('tenants.columns.created'),
                        cell: (tenant) => (
                            <span className="whitespace-nowrap">{moment(locale, tenant.created_at)}</span>
                        ),
                        showFrom: 'lg',
                    },
                ]}
            />
        </div>
    );
}
