import { defineConfig } from 'vite-plus';

export default defineConfig({
    lint: {
        ignorePatterns: [
            'target/**',
            'resources/js/wayfinder/**',
            // The framework's skills, copied as they come: the script that finds its docs prints the path.
            '.agents/skills/**',
            '.claude/skills/**',
        ],
        // No leftovers: debug output, TODO notes and silenced checks without a reason.
        rules: {
            'no-console': 'error',
            'no-warning-comments': 'error',
            'typescript/ban-ts-comment': 'error',
            'unicorn/no-abusive-eslint-disable': 'error',
        },
        options: { denyWarnings: true, typeAware: true, typeCheck: true },
    },
    fmt: {
        printWidth: 120,
        tabWidth: 4,
        singleQuote: true,
        ignorePatterns: ['**/*.md', 'target/**', 'skills-lock.json', 'resources/js/wayfinder/**'],
    },
    test: {
        environment: 'happy-dom',
        include: ['resources/js/tests/**/*.test.{ts,tsx}'],
        setupFiles: ['resources/js/tests/setup.ts'],
        // In an application `@/components/ui` holds its shadcn/ui components; here plain stand-ins. `@/wayfinder` holds
        // what its `wayfinder:generate` writes, here the copy a test checks.
        alias: {
            '@/components/ui': '/resources/js/tests/shadcn',
            '@/wayfinder': '/resources/js/wayfinder',
        },
    },
});
