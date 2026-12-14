import type { Lesson } from '../../types';
import { MAIN_FORMAT } from '../../../engine/types';
import { projectFormats } from '../../../engine/formats';
import { publishState } from '../../../engine/drafts';
import { t, tc } from '../../../i18n';
import { useTrackPreview } from '../../../designer/Tracking';
import { isBehind } from '../../../engine/tracking';
import { designer, hasLayer, layers, project, selected, shown, template, withText } from '../../probe';
import { dd, openWhenReady } from './logic';

/*
 * Before air: what the Operator sets, the formats, the safe areas, camera
 * tracking, publishing and the versions. All in the training project.
 */

const rectTool = () => shown(`.tl-insert .tool[title="${t('Rectangle')}"]`);
const addRect: Lesson['steps'][number] = {
  say: { fr: 'Ajoutez un rectangle : cliquez Rectangle.', en: 'Add a rectangle: click Rectangle.' },
  at: rectTool,
  done: () => hasLayer('rect'),
};
/** The camera of the preview, over the stage. */
const cameraList = () => dd(shown('.tpv .dd-btn'));
/** The safe areas' margins in the Display menu. */
const safeMenuOpen = () => !!withText('.ux2-drow.open', t('Safe area'));
/** The number of versions in the History list. */
const versions = () => document.querySelectorAll('.history-pop .pjp-restore').length;
/** The layer's Set section (right panel). */
function setSection(): HTMLElement | null {
  for (const s of document.querySelectorAll<HTMLElement>('.pp-group'))
    if (s.querySelector(':scope > header span')?.textContent === tc('layer', 'Set') && s.getClientRects().length) return s;
  return null;
}
/** A row of the Set section by its label (its header while it is folded). */
function setRow(label: string): Element | null {
  const s = setSection();
  if (!s) return null;
  if (!s.classList.contains('open')) return s.querySelector('header');
  return [...s.querySelectorAll('.tpv-row')].find((r) => r.querySelector('span')?.textContent === t(label)) ?? s;
}
/** The Set section's « Place on the set ». */
const placeButton = () => {
  const s = setSection();
  return s && !s.classList.contains('open') ? s.querySelector('header') : (s?.querySelector('.tpv-place') ?? null);
};
/** The project's tracking: All templates (no template open), Tracking on (and its cut out). */
const projectTracking = (cut = false): Lesson['steps'][number][] => [
  {
    say: { fr: 'Cliquez dans le vide sous les modèles : à droite, Tous les modèles.', en: 'Click the empty space under the templates: on the right, All templates.' },
    at: '.template-list',
    done: () => !template(),
  },
  {
    say: { fr: 'Tracking : activez-le et choisissez la caméra. Tous les modèles du projet la suivent (à l’antenne après Publier).', en: 'Tracking: switch it on and choose the camera. Every template of the project follows it (on air after Publish).' },
    at: () => shown('.ptk > header .wk-tog'),
    done: () => !!project()?.tracking?.on,
  },
  ...(cut
    ? [
        {
          say: { fr: 'Sans découpe : masqués, ou devant les personnes, pour tous les calques derrière elles. La découpe se règle sur la caméra (Caméras › Masque).', en: 'Without cut out: hidden, or in front of the people, for every layer behind them. The cut out is set on the camera (Cameras › Mask).' },
          at: () => withText('.ptk-row', t('Without cut out')),
          done: 'next' as const,
        },
      ]
    : []),
  {
    say: { fr: 'Rouvrez un modèle.', en: 'Open a template again.' },
    at: '.template-list .template-item',
    done: () => !!template(),
  },
];
/** A simulated camera, chosen over the stage. */
const simulated: Lesson['steps'][number] = {
  say: { fr: 'Au-dessus de l’aperçu : choisissez « Simulée ». Pas besoin de la vraie.', en: 'Above the preview: choose « Simulated ». No need for the real one.' },
  at: cameraList,
  done: () => !!useTrackPreview.getState().sim,
};
/** Brings what a step points at into view once it is there (the right panel scrolls). */
const reveal = (at: () => Element | null) => () => {
  let k = 0;
  const go = () => {
    const el = at();
    if (el) el.scrollIntoView({ block: 'nearest' });
    else if (k++ < 25) setTimeout(go, 200);
  };
  go();
};

/** Versions when the step began. */
let versionsWas = 0;
/** The title safe margin when the lesson began. */
let titleSafeWas = 0.1;

/** designer › air. */
export const lessons: Lesson[] = [
  {
    id: 'designer.air.expose',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Exposer à l’Opérateur', en: 'Expose to the Operator' },
    setup: { kind: 'designer' },
    steps: [
      addRect,
      {
        say: { fr: 'Ouvrez Remplissage, puis cliquez (•) au bout de Couleur.', en: 'Open Fill, then click (•) at the end of Color.' },
        at: () => shown('.pp-row:has(.pp-field.color) .pp-op') ?? withText('.pp-group > header', t('Fill')),
        done: () => selected().some((l) => !!l.bindings.fill),
      },
      {
        say: { fr: 'Allumé : l’Opérateur choisira la couleur. Recliquez pour l’enlever.', en: 'Lit: the Operator will choose the color. Click again to remove it.' },
        at: () => shown('.pp-row .pp-op.on'),
        done: 'next',
      },
    ],
  },
  {
    id: 'designer.air.formats',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Formats 16:9 et 9:16', en: '16:9 and 9:16 formats' },
    setup: { kind: 'designer', example: 'ex-01-journal-televise' },
    steps: [
      {
        say: { fr: 'Le synthé est ouvert. Cliquez + à côté de Principal 16:9.', en: 'The lower third is open. Click + next to Main 16:9.' },
        before: openWhenReady(0),
        at: '.format-bar .add',
        done: () => !!shown('.add-format'),
      },
      {
        say: { fr: 'Choisissez 9:16, puis Ajouter et adapter.', en: 'Choose 9:16, then Add and adapt.' },
        at: () => {
          const card = withText('.add-format .fmt-card', '9:16');
          return card && !card.classList.contains('on') ? card : shown('.add-format footer .btn.primary');
        },
        done: () => {
          const p = project();
          return !!p && projectFormats(p).some((f) => f.height > f.width) && designer().format !== MAIN_FORMAT;
        },
      },
      {
        say: { fr: 'Voici le 9:16 : sa mise en page à part, à retoucher ici.', en: 'Here is 9:16: a layout of its own, to touch up here.' },
        at: '.stage-holder',
        done: 'next',
      },
      {
        say: { fr: 'Cliquez Principal 16:9 : il n’a pas bougé.', en: 'Click Main 16:9: it has not moved.' },
        at: '.format-bar button:first-child',
        done: () => designer().format === MAIN_FORMAT,
      },
    ],
  },
  {
    id: 'designer.air.safe',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Zone de sécurité', en: 'Safe area' },
    setup: { kind: 'designer' },
    steps: [
      {
        say: { fr: 'Cliquez Affichage.', en: 'Click Display.' },
        before: () => void (titleSafeWas = project()?.guides?.titleSafe ?? 0.1),
        at: () => withText('.toolbar .btn', t('Display')),
        done: () => !!shown('.ux2-dmenu'),
      },
      {
        say: { fr: 'Zone de sécurité : cliquez Régler.', en: 'Safe area: click Tune.' },
        at: () => withText('.ux2-drow', t('Safe area'))?.querySelector('.ux2-adj'),
        done: safeMenuOpen,
      },
      {
        say: { fr: 'Sécurité titre : mettez 8 %. Les textes restent dans ce cadre.', en: 'Title safe: set 8%. Texts stay inside this frame.' },
        at: () => shown('.ux2-dsub .gm-row')?.querySelectorAll('input')[1] ?? shown('.ux2-dsub .gm-row'),
        done: () => Math.abs((project()?.guides?.titleSafe ?? 0.1) - titleSafeWas) > 0.001,
      },
      {
        say: { fr: 'Échap : fermez. Le cadre intérieur, c’est la sécurité titre.', en: 'Esc: close. The inner frame is the title safe.' },
        at: () => shown('.ux2-dmenu') ?? shown('.safe-area.title'),
        done: () => !shown('.ux2-dmenu'),
      },
    ],
  },
  {
    id: 'designer.air.tracking',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Fixé au décor', en: 'Fixed to the set' },
    setup: { kind: 'designer' },
    steps: [
      ...projectTracking(),
      simulated,
      addRect,
      {
        say: { fr: 'Décor : Fixé au décor. À l’antenne, il suit la caméra du projet (son nom à côté ; en orange s’il a été posé avec une autre).', en: 'Set: Fixed to the set. On air, it follows the project’s camera (its name beside; orange when placed with another).' },
        before: reveal(() => setSection()),
        at: () => setRow('Fixed to the set'),
        done: () => selected().some((l) => !!l.anchor),
      },
      {
        say: { fr: 'Tirez Pan : le calque reste sur le plateau.', en: 'Drag Pan: the layer stays on the set.' },
        at: () => shown('.tpv-sl'),
        done: () => Math.abs((useTrackPreview.getState().sim?.pan ?? 0) - (useTrackPreview.getState().rest?.pan ?? 0)) > 0.5,
      },
    ],
  },
  {
    id: 'designer.air.behind',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Derrière les personnes', en: 'Behind the people' },
    setup: { kind: 'designer' },
    steps: [
      ...projectTracking(true),
      addRect,
      {
        say: { fr: 'Décor : Derrière les personnes. Le calque passe derrière les gens filmés par la caméra du projet, fixé au décor ou non (la découpe se règle sur la caméra : Caméras › Masque).', en: 'Set: Behind the people. The layer goes behind the people the project’s camera films, fixed to the set or not (the cut out is set on the camera: Cameras › Mask).' },
        before: reveal(() => setRow('Behind the people')),
        at: () => setRow('Behind the people'),
        done: () => layers().some(isBehind),
      },
      {
        say: { fr: 'Placer sur le plateau, puis cliquez le sol dans l’aperçu : il s’y pose, à la bonne distance.', en: 'Place on the set, then click the floor in the preview: it lands there, at the right distance.' },
        before: reveal(() => setSection()),
        at: () => (useTrackPreview.getState().placing ? shown('.tpv-floor') : placeButton()),
        done: () => selected().some((l) => !!l.anchor?.distance) || !useTrackPreview.getState().cam,
      },
    ],
  },
  {
    id: 'designer.air.publish',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Publier', en: 'Publish' },
    setup: { kind: 'designer' },
    steps: [
      addRect,
      {
        say: { fr: 'Le point orange : ces changements ne sont pas encore dans l’Opérateur.', en: 'The orange dot: these changes are not in the Operator yet.' },
        at: '.template-item .tpl-draft',
        done: 'next',
      },
      {
        say: { fr: 'Cliquez Publier, puis confirmez.', en: 'Click Publish, then confirm.' },
        at: () => shown('.modal-back .modal .btn.primary') ?? shown('.ux2-publish'),
        done: () => {
          const p = project();
          const id = template()?.id;
          return !!p && !!id && !!publishState(p, id).published && !publishState(p, id).draft;
        },
      },
      {
        say: { fr: 'Publié : l’Opérateur a ce modèle, gardé en version dans l’historique.', en: 'Published: the Operator has this template, kept as a version in the history.' },
        at: '.history-menu',
        done: 'next',
      },
    ],
  },
  {
    id: 'designer.air.versions',
    cat: 'designer',
    chapter: 'air',
    title: { fr: 'Versions et retour arrière', en: 'Versions and going back' },
    setup: { kind: 'designer' },
    steps: [
      addRect,
      {
        say: { fr: 'Ouvrez l’historique des versions.', en: 'Open the history of the versions.' },
        at: '.history-menu > .top-tool',
        done: () => !!shown('.history-pop'),
      },
      {
        say: { fr: 'Garder une version : tapez une note, puis Garder.', en: 'Keep a version: type a note, then Keep.' },
        before: () => void (versionsWas = versions()),
        at: () => shown('.modal-back .modal') ?? shown('.history-pop .pjp-keep'),
        done: () => versions() > versionsWas,
      },
      {
        say: { fr: 'Supprimez le rectangle : cliquez-le, puis Suppr.', en: 'Delete the rectangle: click it, then Delete.' },
        at: '.stage-holder',
        done: () => !hasLayer('rect'),
      },
      {
        say: { fr: 'Historique : survolez votre version, cliquez Restaurer. Le rectangle revient.', en: 'History: hover your version, click Restore. The rectangle comes back.' },
        at: () => shown('.modal-back .modal') ?? shown('.history-pop') ?? shown('.history-menu > .top-tool'),
        done: () => hasLayer('rect'),
      },
    ],
  },
];
