import { router, usePage } from '@inertiajs/react';
import { fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vite-plus/test';

import { type PageProps } from '@/wayfinder/pages';

import Show from '../../pages/vendor/multi-tenant/Show';
import { type MessageKey, messages } from '../../vendor/multi-tenant/i18n';

const props: PageProps<'vendor/multi-tenant/Show'> = {
    shown: {
        tenant: {
            id: 7,
            slug: 'acme',
            name: 'Acme',
            status: 'suspended',
            failure: null,
            host: 'acme.example.com',
            created_at: '2026-12-01T10:00:00Z',
        },
        database: 'tenant_acme',
        domains: [],
        settings: [],
    },
    urls: {
        show: '/admin/tenants/7',
        domains: '/admin/tenants/7/domains',
        settings: '/admin/tenants/7/settings',
        suspension: '/admin/tenants/7/suspension',
    },
    domain_links: [],
    index: '/admin/tenants',
};

describe.each(['de', 'en'])('Show (%s)', (locale) => {
    const t = (key: MessageKey) => messages[locale][key];

    function show() {
        vi.mocked(usePage).mockReturnValue({ url: '/admin/tenants/7', props: { locale } } as unknown as ReturnType<
            typeof usePage
        >);
        render(<Show {...props} />);
    }

    it('activates a suspended tenant', () => {
        const destroy = vi.spyOn(router, 'delete');
        show();

        fireEvent.click(screen.getByRole('button', { name: t('tenants.show.activate') }));

        expect(destroy).toHaveBeenCalledWith('/admin/tenants/7/suspension', {}, expect.anything());
    });

    it('deletes a tenant only once its slug is typed', () => {
        show();
        fireEvent.click(screen.getByRole('button', { name: t('tenants.show.delete') }));
        const dialog = within(screen.getByRole('alertdialog'));
        const confirm = dialog.getByRole<HTMLButtonElement>('button', { name: t('tenants.show.delete') });
        expect(confirm.disabled).toBe(true);

        fireEvent.change(dialog.getByRole('textbox'), { target: { value: 'acme' } });

        expect(confirm.disabled).toBe(false);
    });
});
