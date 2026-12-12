import type { Lesson } from '../../types';
import { t } from '../../../i18n';
import { onPage, shown, withText } from '../../probe';

/** Unsaved changes on the page (its bar « Discard / Apply »). */
const dirty = () => !!shown('.save-bar.show');

/** admin › integrations. */
export const lessons: Lesson[] = [
  {
    id: 'admin.integrations.data-source',
    cat: 'admin',
    chapter: 'integrations',
    title: { fr: 'Connecteur de données', en: 'Data connector' },
    setup: { kind: 'page', path: '/data' },
    steps: [
      {
        say: { fr: 'Les sources partagées par tous les projets. Cliquez + : nouvelle source.', en: 'The sources all projects share. Click +: new source.' },
        at: () => shown(`.lib-nav-section .icon-btn[title="${t('New data source')}"]`),
        done: () => !!shown('.kind-picker'),
      },
      {
        say: { fr: 'Son type : JSON, CSV ou Google Sheet, RSS, XML… ou Push. Cliquez-en un.', en: 'Its type: JSON, CSV or Google Sheet, RSS, XML… or Push. Click one.' },
        at: '.kind-picker',
        done: { click: '.kind-picker button' },
      },
      {
        say: { fr: 'Tester lit la source une fois et montre ses lignes.', en: 'Test reads the source once and shows its rows.' },
        at: () => withText('.set-card header .btn', t('Test')),
        done: 'next',
      },
      {
        say: { fr: 'Ici, Annuler : rien n’est créé.', en: 'Here, Cancel: nothing is created.' },
        at: '.settings-head .btn:not(.primary):not(.danger)',
        done: () => !shown('.kind-picker'),
      },
    ],
  },
  {
    id: 'admin.integrations.premiere',
    cat: 'admin',
    chapter: 'integrations',
    title: { fr: 'Panneau Premiere Pro', en: 'Premiere Pro panel' },
    setup: { kind: 'page', path: '/system/api' },
    steps: [
      {
        say: { fr: 'Ce bouton télécharge le panneau, déjà réglé sur ce serveur.', en: 'This button downloads the panel, already set to this server.' },
        at: () => shown('.api-tools a.btn'),
        done: 'next',
      },
      {
        say: { fr: 'Décompressez-le, lancez son script d’installation. Puis Premiere : Fenêtre › Extensions › Strata.', en: 'Unzip it, run its install script. Then Premiere: Window › Extensions › Strata.' },
        at: () => shown('.api-tools a.btn'),
        done: 'next',
      },
      {
        say: { fr: 'Le panneau demande une clé d’API. Cliquez Clés d’API.', en: 'The panel asks for an API key. Click API keys.' },
        at: () => withText('.sys-page .lib-nav-item', t('API keys')),
        done: () => onPage(/^\/system\/keys/),
      },
    ],
  },
  {
    id: 'admin.integrations.tracking',
    cat: 'admin',
    chapter: 'integrations',
    title: { fr: 'Caméras', en: 'Cameras' },
    setup: { kind: 'page', path: '/tracking' },
    steps: [
      {
        say: { fr: 'Cliquez + Caméra.', en: 'Click + Camera.' },
        at: () => shown('.tk2-add') ?? shown('.tk-empty .btn'),
        done: dirty,
      },
      {
        say: { fr: '1 Image : l’entrée vidéo de la caméra.', en: '1 Picture: the camera’s video input.' },
        at: () => shown('.tk2-step .dd-btn'),
        done: 'next',
      },
      {
        say: { fr: '2 Position : cliquez le système de tracking trouvé sur le réseau (OpenTrackIO ou FreeD). Sinon : Manuel.', en: '2 Position: click the tracking system found on the network (OpenTrackIO or FreeD). Else: Manual.' },
        at: () => shown('.tk2-found') ?? withText('.tk2-fold', t('Manual')),
        done: 'next',
      },
      {
        say: { fr: '3 Découpe : IA, ou Plateau (balayez le plateau vide, à la main ou par la tourelle en VISCA).', en: '3 Cut out: AI, or Plate (sweep the empty set, by hand or by the head over VISCA).' },
        at: () => shown('.tk2-modes'),
        done: 'next',
      },
      {
        say: { fr: '4 Canaux : leurs graphismes suivent cette caméra (plein) ; ou elle est autorisée, l’opérateur peut y passer (contour). Les calques fixés au décor sont posés pour une caméra : en changer les décale.', en: '4 Channels: their graphics follow this camera (filled); or it is allowed, the operator may switch to it (outlined). Layers fixed to the set are placed for one camera: another moves them wrong.' },
        at: () => shown('.tk2-chips'),
        done: 'next',
      },
      {
        say: { fr: 'Retard au mélangeur : les images de retard réglées sur le mélangeur pour cette caméra (retardez l’audio d’autant, et pareil pour toutes les caméras coupées entre elles). Appliqué tel quel ; « Trop court » si elle a besoin de plus.', en: 'Delay at the mixer: the frames the mixer delays this camera by (delay the sound as much, the same for every camera cut between). Applied as it is; « Too short » when it needs more.' },
        at: () => shown('.tk2-mixer'),
        done: 'next',
      },
      {
        say: { fr: 'Abandonner : rien n’est changé.', en: 'Discard: nothing changes.' },
        at: '.save-bar.show .btn:not(.primary)',
        done: () => !dirty(),
      },
    ],
  },
];
