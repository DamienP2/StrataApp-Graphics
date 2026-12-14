import { t, tc } from '../i18n';
import { confirmDialog } from '../ui/dialogs';

/** An on/off switch (outputs and inputs): turning it off is confirmed (`offTitle`: the question). */
export function OnSwitch({ on, onChange, label, mini, offTitle }: { on: boolean; onChange: (on: boolean) => void; label?: string; mini?: boolean; offTitle?: string }) {
  const change = async (v: boolean) => {
    if (!v && !(await confirmDialog({ title: offTitle ?? t('Turn off?'), confirm: t('Turn off'), danger: true }))) return;
    onChange(v);
  };
  return (
    <label className={`switch oc-switch ${mini ? 'mini' : ''}`} title={on ? tc('output', 'On') : tc('output', 'Off')} onPointerDown={(e) => e.stopPropagation()}>
      <input type="checkbox" checked={on} onChange={(e) => void change(e.target.checked)} />
      {label && <span>{label}</span>}
    </label>
  );
}
