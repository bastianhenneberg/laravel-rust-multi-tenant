import { type ComponentProps, type ReactNode } from 'react';

export function Select({
    children,
}: {
    value: string;
    onValueChange: (value: string) => void;
    disabled?: boolean;
    children: ReactNode;
}) {
    return children;
}

export function SelectTrigger(props: ComponentProps<'button'>) {
    return <button type="button" role="combobox" {...props} />;
}

export function SelectValue() {
    return null;
}

export function SelectContent(props: ComponentProps<'div'>) {
    return <div {...props} />;
}

export function SelectItem({ value, children }: { value: string; children: ReactNode }) {
    return <span data-value={value}>{children}</span>;
}
