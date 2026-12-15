import { Head } from '@inertiajs/react';
import { type FormEvent, type ReactNode, useId, useState } from 'react';

import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
    Dialog,
    DialogContent,
    DialogDescription,
    DialogFooter,
    DialogHeader,
    DialogTitle,
} from '@/components/ui/dialog';
import { FieldDescription, FieldGroup } from '@/components/ui/field';
import { type TenantStatus } from '@/wayfinder/pages';

import { type MessageKey, useTranslation } from './i18n';

// The frame of the console's pages: a header across the full width, sections with their title and explanation on the
// left and their content on the right, and the few pieces they share.
export function PageHeader({
    title,
    description,
    actions,
}: {
    title: string;
    description?: ReactNode;
    actions?: ReactNode;
}) {
    return (
        <header className="flex flex-wrap items-end justify-between gap-4">
            <Head title={title} />
            <div className="grid min-w-0 gap-1">
                <h1 className="text-xl font-semibold wrap-anywhere">{title}</h1>
                {description && <div className="text-sm text-muted-foreground">{description}</div>}
            </div>
            {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
        </header>
    );
}

export function FormSection({
    title,
    description,
    children,
}: {
    title: string;
    description?: string;
    children: ReactNode;
}) {
    const id = useId();

    return (
        <section
            aria-labelledby={id}
            className="grid gap-x-10 gap-y-4 border-t pt-8 md:grid-cols-[minmax(0,1fr)_minmax(0,2fr)]"
        >
            <div className="grid content-start gap-1">
                <h2 id={id} className="text-base font-medium">
                    {title}
                </h2>
                {description && <FieldDescription>{description}</FieldDescription>}
            </div>
            <FieldGroup className="min-w-0">{children}</FieldGroup>
        </section>
    );
}

export function FormActions({ children }: { children: ReactNode }) {
    return <div className="flex flex-wrap items-center justify-end gap-3">{children}</div>;
}

/** A tenant's status, and whether the last work on it failed. */
export function StatusBadge({ status, failed }: { status: TenantStatus; failed?: boolean }) {
    const { t } = useTranslation();

    return (
        <span className="inline-flex flex-wrap gap-1">
            <Badge variant={status === 'active' ? 'default' : status === 'suspended' ? 'secondary' : 'outline'}>
                {t(`tenants.status.${status}` as MessageKey)}
            </Badge>
            {failed && <Badge variant="destructive">{t('tenants.failed')}</Badge>}
        </span>
    );
}

// Asks before a change, as a form of its own so Enter confirms. The dialog renders in a portal, yet React bubbles its
// submit along the component tree to any form the dialog sits in, so it stops there.
export function ConfirmDialog({
    open,
    title,
    description,
    confirm,
    destructive = false,
    ready = true,
    processing,
    onCancel,
    onConfirm,
    children,
}: {
    open: boolean;
    title: string;
    description: string;
    confirm: string;
    destructive?: boolean;
    ready?: boolean;
    processing: boolean;
    onCancel: () => void;
    onConfirm: () => void;
    children?: ReactNode;
}) {
    const { t } = useTranslation();

    function submit(event: FormEvent) {
        event.preventDefault();
        event.stopPropagation();
        onConfirm();
    }

    return (
        <Dialog open={open} onOpenChange={(isOpen) => !isOpen && !processing && onCancel()}>
            <DialogContent
                role={destructive ? 'alertdialog' : 'dialog'}
                className="flex max-h-[calc(100dvh-2rem)] flex-col"
            >
                <form onSubmit={submit} className="flex min-h-0 flex-col gap-6">
                    <DialogHeader>
                        <DialogTitle className="wrap-anywhere">{title}</DialogTitle>
                        <DialogDescription>{description}</DialogDescription>
                    </DialogHeader>
                    {children && (
                        <div className="-mx-6 -my-1 grid min-h-0 gap-6 overflow-y-auto px-6 py-1">{children}</div>
                    )}
                    <DialogFooter>
                        <Button type="button" variant="outline" onClick={onCancel}>
                            {t('tenants.show.cancel')}
                        </Button>
                        <Button
                            type="submit"
                            variant={destructive ? 'destructive' : 'default'}
                            disabled={processing || !ready}
                        >
                            {confirm}
                        </Button>
                    </DialogFooter>
                </form>
            </DialogContent>
        </Dialog>
    );
}

// Copies a text and says so on the button itself, so the console needs no toaster of its own.
export function CopyButton({ text }: { text: string }) {
    const { t } = useTranslation();
    const [copied, setCopied] = useState(false);

    return (
        <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() =>
                void navigator.clipboard.writeText(text).then(
                    () => setCopied(true),
                    () => setCopied(false),
                )
            }
            onBlur={() => setCopied(false)}
        >
            {copied ? t('tenants.show.copied') : t('tenants.show.copy')}
        </Button>
    );
}

/** A moment the server sent, in the reader's language. */
export function moment(locale: string, at: string | null): string {
    return at ? new Date(at).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' }) : '—';
}
