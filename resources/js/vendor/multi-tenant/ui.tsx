import { createContext, type ReactNode, useContext } from 'react';

/** A column of a list: `id` is also the name the server sorts by. */
export interface TenantsTableColumn<T> {
    id: string;
    header: string;
    cell: (row: T) => ReactNode;
    sortable?: boolean | 'desc-first';
    hideable?: boolean;
    showFrom?: 'sm' | 'md' | 'lg' | '2xl';
    className?: string;
}

/** A filter above a list, as the application draws its filters: `name` is the query parameter the server reads. */
export type TenantsTableFilter =
    | {
          kind: 'select';
          name: string;
          label: string;
          options: { value: string | number; label: string }[];
          clears?: string[];
      }
    | { kind: 'search'; label: string };

/** A list as the application draws all of its lists; with `query` and `pages` the server filters and pages it. */
export interface TenantsTableProps<T> {
    id: string;
    label: string;
    columns: TenantsTableColumn<T>[];
    rows: T[];
    rowKey: (row: T) => string | number;
    empty: string;
    query?: Record<string, string | number | null>;
    pages?: { current: number; last: number; total: number; previous: string | null; next: string | null };
    filters?: TenantsTableFilter[];
    actions?: ReactNode;
}

export type TenantsDataTable = <T extends object>(props: TenantsTableProps<T>) => ReactNode;

const DataTable = createContext<TenantsDataTable | null>(null);

/** Hands the application's table to the console's pages, so their lists look like all of its lists. */
export function TenantsUi({ DataTable: table, children }: { DataTable: TenantsDataTable; children: ReactNode }) {
    return <DataTable.Provider value={table}>{children}</DataTable.Provider>;
}

export function useDataTable(): TenantsDataTable {
    const table = useContext(DataTable);

    if (!table) {
        throw new Error('laravel-rust-multi-tenant: render its pages inside <TenantsUi DataTable={…}>.');
    }

    return table;
}
