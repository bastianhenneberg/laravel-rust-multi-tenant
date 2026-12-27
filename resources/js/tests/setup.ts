import { router } from '@inertiajs/react';
import { cleanup } from '@testing-library/react';
import { afterEach, vi } from 'vite-plus/test';

// Pages read their props through usePage, which a test hands in; the document head belongs to the
// app around them. Every visit, a form's included, goes through the one router, which a test
// watches instead of reaching a server...
vi.mock('@inertiajs/react', async (importOriginal) => ({
    ...(await importOriginal<typeof import('@inertiajs/react')>()),
    Head: () => null,
    usePage: vi.fn(),
    setLayoutProps: vi.fn(),
}));

for (const method of ['visit', 'get', 'post', 'put', 'patch', 'delete', 'reload'] as const) {
    vi.spyOn(router, method).mockImplementation(() => undefined);
}

afterEach(cleanup);
