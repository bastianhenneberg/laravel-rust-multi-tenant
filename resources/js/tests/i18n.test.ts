import { usePage } from '@inertiajs/react';
import { renderHook } from '@testing-library/react';
import { describe, expect, it, vi } from 'vite-plus/test';

import { useTranslation } from '../vendor/multi-tenant/i18n';

vi.mock('@inertiajs/react', () => ({ usePage: vi.fn() }));

function translationIn(locale: string, translations = {}) {
    vi.mocked(usePage).mockReturnValue({ props: { locale, translations } } as unknown as ReturnType<typeof usePage>);

    return renderHook(() => useTranslation()).result.current;
}

describe('the translation', () => {
    it("takes the application's wording, shared by whole keys or by groups", () => {
        for (const translations of [{ 'tenants.title': 'Ours' }, { tenants: { title: 'Ours' } }]) {
            const { t, text } = translationIn('en', translations);

            expect(t('tenants.title')).toBe('Ours');
            expect(text('tenants.title')).toBe('Ours');
        }
    });

    it("words a setting's label the application names by a key of its own", () => {
        for (const translations of [{ 'app.settings.plan': 'Plan' }, { app: { settings: { plan: 'Plan' } } }]) {
            expect(translationIn('en', translations).text('app.settings.plan')).toBe('Plan');
        }
    });

    it('shows a text that is no key as it is', () => {
        expect(translationIn('de').text('Plan of the customer')).toBe('Plan of the customer');
    });
});
