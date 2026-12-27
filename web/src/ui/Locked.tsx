import type { ReactNode } from 'react';

/** Des réglages que la personne lit sans pouvoir les changer : grisés, à la même place. */
export function Locked({ when, children }: { when: boolean; children: ReactNode }) {
  if (!when) return children;
  return (
    <fieldset disabled style={{ display: 'contents' }}>
      {children}
    </fieldset>
  );
}
