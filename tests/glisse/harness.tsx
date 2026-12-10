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
          <PrismButton id="glass-button">Glass action</PrismButton>
          <PrismSwitch aria-label="Gloss switch" defaultChecked />
          <PrismSegmented
            aria-label="Segment choice"
            items={[
              { value: 'alpha', label: 'Alpha' },
              { value: 'beta', label: 'Beta' },
            ]}
            defaultValue="alpha"
          />
          <PrismSelect
            aria-label="Select choice"
            items={[
              { value: 'one', label: 'One' },
              { value: 'two', label: 'Two' },
            ]}
            defaultValue="one"
          />
          <PrismRadioGroup
            aria-label="Radio choice"
            items={[
              { value: 'a', label: 'A' },
              { value: 'b', label: 'B' },
            ]}
            defaultValue="a"
          />
          <PrismSlider aria-label="Slider" defaultValue={40} />
          <PrismStepper aria-label="Stepper" defaultValue={2} />
          <PrismInput aria-label="Input" defaultValue="Text" />
          <PrismSearchField aria-label="Search" />
          <PrismMenu
            aria-label="Actions menu"
            items={[
              { label: 'Rename', onSelect: () => undefined },
              'separator',
              { label: 'Delete', destructive: true, onSelect: () => undefined },
            ]}
          />
          <PrismModal title="Modal title">
            <p>Modal body</p>
          </PrismModal>
          <PrismToolbar
            aria-label="Toolbar"
            items={[[{ label: 'Bold', pressed: true }], 'spacer']}
          />
          <PrismProgress value={40} />
          <PrismSpinner size="md" />
          <PrismGlass className="harness-glass">Glass content</PrismGlass>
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
