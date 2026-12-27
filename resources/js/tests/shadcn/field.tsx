import { type ComponentProps } from 'react';

export function Field(props: ComponentProps<'div'>) {
    return <div {...props} />;
}

export function FieldGroup(props: ComponentProps<'div'>) {
    return <div {...props} />;
}

export function FieldLabel(props: ComponentProps<'label'>) {
    return <label {...props} />;
}

export function FieldDescription(props: ComponentProps<'p'>) {
    return <p {...props} />;
}

export function FieldError({ children }: ComponentProps<'div'>) {
    return children ? <p role="alert">{children}</p> : null;
}
