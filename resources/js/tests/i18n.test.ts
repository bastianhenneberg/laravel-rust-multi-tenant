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
            expect(translationIn('en', translations).t('tenants.title')).toBe('Ours');
        }
    });
});
