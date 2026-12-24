import { defineConfig } from 'vite-plus';

export default defineConfig({
    lint: {
        ignorePatterns: [
            'target/**',
            // They need an application's shadcn/ui components and the types its `wayfinder:generate` writes.
            'resources/js/**/*.tsx',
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
        ignorePatterns: ['**/*.md', 'target/**', 'skills-lock.json', 'resources/js/**/*.tsx'],
    },
    test: {
        environment: 'happy-dom',
        include: ['resources/js/tests/**/*.test.ts'],
    },
});
