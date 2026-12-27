import { type ComponentProps } from 'react';

export function Badge({
    variant: _variant,
    ...props
}: ComponentProps<'span'> & { variant?: 'default' | 'secondary' | 'outline' | 'destructive' }) {
    return <span {...props} />;
}
