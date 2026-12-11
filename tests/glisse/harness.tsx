import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import '../../src/index.css';
import { MaterialSurface } from '../../src/components/MaterialSurface';
import {
  GlisseTheme,
  PrismButton,
  PrismGlass,
  PrismInput,
  PrismMenu,
  PrismModal,
  PrismProgress,
  PrismRadioGroup,
  PrismSearchField,
  PrismSegmented,
  PrismSelect,
  PrismSlider,
  PrismSpinner,
  PrismStepper,
  PrismSwitch,
  PrismToolbar,
  SquircleFilter,
} from '../../src/components/glisse';
import { applyAccentColor } from '../../src/utils/accentColor';

const query = new URLSearchParams(location.search);
const requestedTheme = query.get('theme');
const themeStyle =
  requestedTheme === 'industrial' || requestedTheme === 'glass'
    ? requestedTheme
    : ('gloss' as const);
const mode = query.get('mode') === 'light' ? 'light' : 'dark';
const contract = query.has('contract');

document.documentElement.className = `theme-${themeStyle} mode-${mode}`;
applyAccentColor(query.get('accent') ?? '#38BDF8');

function Harness() {
  return (
    <GlisseTheme theme={mode} active={themeStyle === 'gloss'}>
      <SquircleFilter />
      <div className="liquid-gloss-app harness-stage">
        <MaterialSurface className="harness-surface large-surface" layer="panel">
          <h1>Large squircle surface</h1>
          <p>
            The surface uses native corner-shape where possible, with a single
            background-only SVG filter fallback.
          </p>
        </MaterialSurface>

        <div className="harness-neighbor" data-testid="neighbor">
          Neighbour surface must not receive the squircle filter or its bleed.
        </div>

        <section className="harness-controls" aria-label="Prism Glisse controls">
          <PrismButton id="filled-button" variant="filled">
            Filled action
          </PrismButton>
          <PrismButton id="destructive-button" variant="destructive">
            Delete
          </PrismButton>
          <PrismButton id="glass-button" className="contract-button">Glass action</PrismButton>
          <PrismSwitch aria-label="Gloss switch" defaultChecked className="contract-switch" />
          <PrismSegmented
            aria-label="Segment choice"
            className="contract-segmented"
            items={[
              { value: 'alpha', label: 'Alpha' },
              { value: 'beta', label: 'Beta' },
            ]}
            defaultValue="alpha"
          />
          <PrismSelect
            aria-label="Select choice"
            className="contract-select"
            items={[
              { value: 'one', label: 'One' },
              { value: 'two', label: 'Two' },
            ]}
            defaultValue="one"
          />
          <PrismRadioGroup
            aria-label="Radio choice"
            className="contract-radio"
            items={[
              { value: 'a', label: 'A' },
              { value: 'b', label: 'B' },
            ]}
            defaultValue="a"
          />
          <PrismSlider aria-label="Slider" defaultValue={40} className="contract-slider" />
          <PrismStepper aria-label="Stepper" defaultValue={2} className="contract-stepper" />
          <PrismInput
            aria-label="Input"
            defaultValue="Text"
            className="contract-input"
            {...({ 'data-state': 'caller', 'data-theme': 'light', 'data-orientation': 'vertical' } as Record<string, string>)}
          />
          <PrismSearchField aria-label="Search" className="contract-search" />
          <PrismMenu
            aria-label="Actions menu"
            className="contract-menu"
            items={[
              { label: 'Rename', onSelect: () => undefined },
              'separator',
              { label: 'Delete', destructive: true, onSelect: () => undefined },
            ]}
          />
          <PrismModal title="Modal title" className="contract-modal" defaultOpen={contract}>
            <p>Modal body</p>
            <button type="button" className="modal-inner-control">Inner control</button>
          </PrismModal>
          <PrismToolbar
            aria-label="Toolbar"
            className="contract-toolbar"
            items={[[{ label: 'Bold', pressed: true }], 'spacer']}
          />
          <PrismProgress value={40} className="contract-progress" />
          <PrismSpinner size="md" className="contract-spinner" />
          <PrismGlass className="harness-glass contract-glass">Glass content</PrismGlass>
        </section>
      </div>
    </GlisseTheme>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Harness />
  </StrictMode>,
);
