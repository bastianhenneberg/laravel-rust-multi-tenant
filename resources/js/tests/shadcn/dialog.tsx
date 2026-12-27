import { type ComponentProps, type ReactNode } from 'react';

// One dialog at a time in a test, so its title can name it by a fixed id.
export function Dialog({
    open,
    children,
}: {
    open: boolean;
    onOpenChange?: (open: boolean) => void;
    children: ReactNode;
}) {
    return open ? children : null;
}

export function DialogContent({ role = 'dialog', ...props }: ComponentProps<'div'>) {
    return <div role={role} aria-labelledby="dialog-title" {...props} />;
}

export function DialogHeader(props: ComponentProps<'div'>) {
    return <div {...props} />;
}

export function DialogFooter(props: ComponentProps<'div'>) {
    return <div {...props} />;
}

export function DialogTitle(props: ComponentProps<'h2'>) {
    return <h2 {...props} id="dialog-title" />;
}

export function DialogDescription(props: ComponentProps<'p'>) {
    return <p {...props} />;
}
