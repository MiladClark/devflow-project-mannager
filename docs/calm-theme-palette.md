# Calm theme — palette & implementation spec

> **فارسی (خلاصه):** «Calm» یک تم خنثی و کم‌خیرگی است برای کار طولانی. حالت تیره
> زغالی نرم است (هرگز `#000`) و حالت روشن کاغذی گرم (هرگز `#fff`). متن‌ها هم هیچ‌وقت
> سفید یا سیاه مطلق نیستند. رنگ اصلی یک آبی آرام و کم‌اشباع است، **نه سبز**. سبز، زرد
> و قرمز فقط برای وضعیت‌ها (موفق، هشدار، خطا) استفاده می‌شوند. همه‌ی ترکیب‌های متن حداقل
> استاندارد WCAG AA را دارند. این فایل را مستقیم به پروژه‌ی دیگر (یا به یک دستیار AI)
> بدهید؛ کدهای آماده‌ی کپی در بخش‌های ۳ تا ۶ هستند.

Source: DevFlow Manager (`src/index.css`, `src/lib/theme.ts`). All values below are exact.

---

## 1. Principles

- **Low glare, both modes.** Dark is a soft charcoal (`#1c1e22`), never pure black. Light is warm
  paper (`#f2f1ec`), never pure white. Text stops short of pure white or black.
- **One calm accent: muted blue.** It is used for primary buttons, links, focus rings, toggles,
  selected states and charts. **Do not use green as the brand or accent color.**
- **Status colors are semantic only.** Green means success/running, amber means warning, red means
  error or destructive, blue means info. In dark mode they are slightly desaturated so they read as
  calm, not neon.
- **Depth comes from surfaces, not heavy shadows.** There are three surface levels plus a subtle
  border. Shadows are soft and tinted: cool in dark mode, warm in light mode.
- **Contrast:** every text/background pair is at least 4.5:1 (WCAG AA). The measured values are in
  section 8.

---

## 2. Palette

### 2.1 Dark mode

| Role | Token | Hex |
|---|---|---|
| App background | `bg` | `#1c1e22` |
| Surface (cards, panels, popovers) | `surface` | `#24272c` |
| Surface 2 (header, sidebar, insets, table head) | `surface-2` | `#202226` |
| Border / divider | `border` | `#343841` |
| **Accent** (primary buttons, links, toggles, focus) | `accent` | **`#7ea6e0`** |
| Accent hover / pressed-light | `accent-hover` | `#9bbbe8` |
| Text on accent fill | `on-accent` | `#12161d` |
| Drag / grab highlight | `drag` | `#2b2e34` |
| Shadow color | `shadow` | `rgba(8, 9, 11, 0.42)` |

**Text and neutral scale (dark):**

| Token | Hex | Typical use |
|---|---|---|
| `text-primary` | `#e8e9ed` | Headings, primary text |
| `neutral-200` | `#dcdee3` | Emphasised body text |
| `text-secondary` (`neutral-300`) | `#c6c9d0` | Body text |
| `text-muted` (`neutral-400`) | `#a3a7b1` | Secondary labels |
| `text-subtle` (`neutral-500`) | `#8a8f99` | Captions, placeholders, meta |
| `neutral-600` | `#676c76` | Disabled text, icons at rest |
| `neutral-700` | `#41454d` | Strong borders, scrollbar thumb |
| `neutral-800` | `#2e3137` | Hover background on surface |
| `neutral-900` | `#18191d` | Deepest well / code blocks |

**Status (dark):**

| Role | Fill / icon | Lighter (hover, text on tinted badge) |
|---|---|---|
| Success | `#5ccb9c` | `#86d9b5` |
| Warning | `#e5b45a` | `#ecc77e` |
| Danger | `#ef7d8d` | — |
| Info | `#6db6e8` | — |

### 2.2 Light mode

| Role | Token | Hex |
|---|---|---|
| App background | `bg` | `#f2f1ec` |
| Surface (cards, panels, popovers) | `surface` | `#faf9f6` |
| Surface 2 (header, sidebar, insets, table head) | `surface-2` | `#ebe9e3` |
| Border / divider | `border` | `#dcd9d0` |
| **Accent** | `accent` | **`#2f5f9e`** |
| Accent hover | `accent-hover` | `#3a6cad` |
| Text on accent fill | `on-accent` | `#fbfaf7` |
| Drag / grab highlight | `drag` | `#e9e6de` |
| Shadow color | `shadow` | `rgba(60, 52, 36, 0.16)` |

**Text and neutral scale (light):**

| Token | Hex | Typical use |
|---|---|---|
| `text-primary` | `#2a2c30` | Headings, primary text |
| `neutral-200` | `#30333a` | Emphasised body text |
| `text-secondary` (`neutral-300`) | `#41454c` | Body text |
| `text-muted` (`neutral-400`) | `#555961` | Secondary labels |
| `text-subtle` (`neutral-500`) | `#62666e` | Captions, placeholders, meta |
| `neutral-600` | `#94979d` | Disabled text, icons at rest |
| `neutral-700` | `#d1cdc3` | Strong borders, scrollbar thumb |
| `neutral-800` | `#e4e1d9` | Hover background on surface |
| `neutral-900` | `#efede7` | Subtle well / code blocks |

**Status (light):** there are two variants per role. Use the **text** variant for small text (it
passes AA at 5:1 or better on every light surface and on its own 10% tinted badge). Use the **fill/icon** variant for icons, dots,
badge backgrounds and large text (3:1 or better).

| Role | Fill / icon | Text (AA-safe) |
|---|---|---|
| Success | `#059669` | `#04704f` |
| Warning | `#d97706` | `#9a4a0a` |
| Danger | `#e11d48` | `#b3123a` |
| Info | `#0284c7` | `#075985` |

### 2.3 Data-visualisation colors (charts)

| Series | Dark | Light |
|---|---|---|
| Primary series (= accent) | `#7ea6e0` | `#2f5f9e` |
| Secondary series (upload / comparison) | `#b7a3e6` | `#7d5bc4` |
| Category 1 (e.g. Ethernet) | `#72b8e6` | `#2f78ad` |
| Category 2 (e.g. Wi-Fi) | `#a99be0` | `#6a55b8` |
| Category 3 (e.g. Cellular) | `#e2b860` | `#a86d14` |
| Category 4 (e.g. VPN) | `#6fcca2` | `#059669` |

Use the series color for the line or bar. For area fills, use the same color at about 13% opacity.

---

## 3. Drop-in CSS (custom properties)

Framework-agnostic. Dark is the default. Light applies with `data-mode="light"`, or automatically
via the OS setting when no explicit mode is set.

```css
/* ============ Calm theme ============ */
:root,
[data-theme="calm"] {
  color-scheme: dark;
  /* surfaces */
  --calm-bg: #1c1e22;
  --calm-surface: #24272c;
  --calm-surface-2: #202226;
  --calm-border: #343841;
  --calm-drag: #2b2e34;
  /* accent */
  --calm-accent: #7ea6e0;
  --calm-accent-hover: #9bbbe8;
  --calm-on-accent: #12161d;
  /* text */
  --calm-text-primary: #e8e9ed;
  --calm-text-secondary: #c6c9d0;
  --calm-text-muted: #a3a7b1;
  --calm-text-subtle: #8a8f99;
  --calm-text-disabled: #676c76;
  /* neutral scale */
  --calm-neutral-200: #dcdee3;
  --calm-neutral-300: #c6c9d0;
  --calm-neutral-400: #a3a7b1;
  --calm-neutral-500: #8a8f99;
  --calm-neutral-600: #676c76;
  --calm-neutral-700: #41454d;
  --calm-neutral-800: #2e3137;
  --calm-neutral-900: #18191d;
  /* status: fill/icon + text */
  --calm-success: #5ccb9c;
  --calm-success-text: #86d9b5;
  --calm-warning: #e5b45a;
  --calm-warning-text: #ecc77e;
  --calm-danger: #ef7d8d;
  --calm-danger-text: #ef7d8d;
  --calm-info: #6db6e8;
  --calm-info-text: #6db6e8;
  /* charts */
  --calm-chart-1: #7ea6e0;
  --calm-chart-2: #b7a3e6;
  --calm-chart-3: #72b8e6;
  --calm-chart-4: #a99be0;
  --calm-chart-5: #e2b860;
  --calm-chart-6: #6fcca2;
  /* elevation */
  --calm-shadow-color: rgba(8, 9, 11, 0.42);
  --calm-shadow-lg: 0 24px 48px -16px var(--calm-shadow-color), 0 2px 6px -2px var(--calm-shadow-color);
  --calm-shadow-sm: 0 1px 2px var(--calm-shadow-color);
  --calm-focus-ring: 0 0 0 2px var(--calm-bg), 0 0 0 4px var(--calm-accent);
}

[data-theme="calm"][data-mode="light"] {
  color-scheme: light;
  --calm-bg: #f2f1ec;
  --calm-surface: #faf9f6;
  --calm-surface-2: #ebe9e3;
  --calm-border: #dcd9d0;
  --calm-drag: #e9e6de;
  --calm-accent: #2f5f9e;
  --calm-accent-hover: #3a6cad;
  --calm-on-accent: #fbfaf7;
  --calm-text-primary: #2a2c30;
  --calm-text-secondary: #41454c;
  --calm-text-muted: #555961;
  --calm-text-subtle: #62666e;
  --calm-text-disabled: #94979d;
  --calm-neutral-200: #30333a;
  --calm-neutral-300: #41454c;
  --calm-neutral-400: #555961;
  --calm-neutral-500: #62666e;
  --calm-neutral-600: #94979d;
  --calm-neutral-700: #d1cdc3;
  --calm-neutral-800: #e4e1d9;
  --calm-neutral-900: #efede7;
  --calm-success: #059669;
  --calm-success-text: #04704f;
  --calm-warning: #d97706;
  --calm-warning-text: #9a4a0a;
  --calm-danger: #e11d48;
  --calm-danger-text: #b3123a;
  --calm-info: #0284c7;
  --calm-info-text: #075985;
  --calm-chart-1: #2f5f9e;
  --calm-chart-2: #7d5bc4;
  --calm-chart-3: #2f78ad;
  --calm-chart-4: #6a55b8;
  --calm-chart-5: #a86d14;
  --calm-chart-6: #059669;
  --calm-shadow-color: rgba(60, 52, 36, 0.16);
}

/* "System" mode: follow the OS when no explicit data-mode is set */
@media (prefers-color-scheme: light) {
  [data-theme="calm"]:not([data-mode]) {
    color-scheme: light;
    --calm-bg: #f2f1ec;
    --calm-surface: #faf9f6;
    --calm-surface-2: #ebe9e3;
    --calm-border: #dcd9d0;
    --calm-drag: #e9e6de;
    --calm-accent: #2f5f9e;
    --calm-accent-hover: #3a6cad;
    --calm-on-accent: #fbfaf7;
    --calm-text-primary: #2a2c30;
    --calm-text-secondary: #41454c;
    --calm-text-muted: #555961;
    --calm-text-subtle: #62666e;
    --calm-text-disabled: #94979d;
    --calm-neutral-200: #30333a;
    --calm-neutral-300: #41454c;
    --calm-neutral-400: #555961;
    --calm-neutral-500: #62666e;
    --calm-neutral-600: #94979d;
    --calm-neutral-700: #d1cdc3;
    --calm-neutral-800: #e4e1d9;
    --calm-neutral-900: #efede7;
    --calm-success: #059669;
    --calm-success-text: #04704f;
    --calm-warning: #d97706;
    --calm-warning-text: #9a4a0a;
    --calm-danger: #e11d48;
    --calm-danger-text: #b3123a;
    --calm-info: #0284c7;
    --calm-info-text: #075985;
    --calm-chart-1: #2f5f9e;
    --calm-chart-2: #7d5bc4;
    --calm-chart-3: #2f78ad;
    --calm-chart-4: #6a55b8;
    --calm-chart-5: #a86d14;
    --calm-chart-6: #059669;
    --calm-shadow-color: rgba(60, 52, 36, 0.16);
  }
}

/* base application */
body {
  background: var(--calm-bg);
  color: var(--calm-text-secondary);
}
h1, h2, h3, h4 { color: var(--calm-text-primary); }
a { color: var(--calm-accent); }
a:hover { color: var(--calm-accent-hover); }
:focus-visible { outline: none; box-shadow: var(--calm-focus-ring); }
::selection { background: color-mix(in srgb, var(--calm-accent) 30%, transparent); }
```

---

## 4. Component recipes

| Component | Background | Text | Border | Hover / active |
|---|---|---|---|---|
| Page | `bg` | `text-secondary` | — | — |
| Card / panel | `surface` | `text-secondary` | `1px border` | — |
| Header / sidebar | `surface-2` | `text-muted` (icons) | `1px border` on the inner edge | row hover `neutral-800` |
| Nav item (active) | accent at 12% opacity | `accent` | — | — |
| Primary button | `accent` | `on-accent` | none | `accent-hover`; pressed: scale 0.98 |
| Secondary button | `surface` | `text-primary` | `1px border` | bg `neutral-800` |
| Ghost / icon button | transparent | `text-muted` | none | bg `neutral-800`, text `text-primary` |
| Danger button | dark `#ef7d8d` / light `#b3123a` | dark `#12161d` (6.90:1) / light `#fbfaf7` (6.57:1) | none | about 8% darker |
| Input / select | `surface-2` | `text-primary`; placeholder `text-subtle` | `1px border` | focus: `focus-ring` |
| Toggle (on) | `accent` track, `on-accent` knob | — | — | — |
| Toggle (off) | `neutral-700` track, `surface` knob | — | — | — |
| Badge (status) | status fill at 12–15% opacity | status **text** variant | status at 30% opacity | — |
| Table header | `surface-2` | `text-subtle` (uppercase, 11–12 px) | bottom `border` | — |
| Table row | `surface` | `text-secondary` | bottom `border` | bg `neutral-800` |
| Popover / dropdown / modal | `surface` | `text-secondary` | `1px border` | `shadow-lg` |
| Modal scrim | `#0b0c0e` at 55% (dark), `#2a2c30` at 25% (light) | — | — | — |
| Tooltip | `neutral-900` (dark) / `text-primary` (light) | `text-primary` (dark, 14.48:1) / `surface` (light, 13.28:1) | — | — |
| Code / log well | `neutral-900` | `text-secondary`, monospace | `1px border` | — |
| Chart grid lines | `border` | axis labels `text-subtle` | — | — |

Radii used in DevFlow: 8 px for controls, 12 px for cards, 16 px for popovers and modals.

---

## 5. Tailwind CSS v4 mapping (`@theme`)

```css
@import "tailwindcss";

@theme {
  --color-bg: var(--calm-bg);
  --color-surface: var(--calm-surface);
  --color-surface-2: var(--calm-surface-2);
  --color-border: var(--calm-border);
  --color-accent: var(--calm-accent);
  --color-accent-hover: var(--calm-accent-hover);
  --color-on-accent: var(--calm-on-accent);
  --color-fg: var(--calm-text-primary);
  --color-fg-2: var(--calm-text-secondary);
  --color-fg-muted: var(--calm-text-muted);
  --color-fg-subtle: var(--calm-text-subtle);
  --color-success: var(--calm-success);
  --color-success-fg: var(--calm-success-text);
  --color-warning: var(--calm-warning);
  --color-warning-fg: var(--calm-warning-text);
  --color-danger: var(--calm-danger);
  --color-danger-fg: var(--calm-danger-text);
  --color-info: var(--calm-info);
  --color-info-fg: var(--calm-info-text);
}
/* usage: bg-surface border-border text-fg-2 hover:bg-accent-hover … */
```

(Keep the section 3 variables in the same stylesheet, so the Tailwind tokens resolve per mode.)

---

## 6. Design tokens (JSON)

```json
{
  "calm": {
    "dark": {
      "bg": "#1c1e22", "surface": "#24272c", "surface2": "#202226", "border": "#343841", "drag": "#2b2e34",
      "accent": "#7ea6e0", "accentHover": "#9bbbe8", "onAccent": "#12161d",
      "text": { "primary": "#e8e9ed", "secondary": "#c6c9d0", "muted": "#a3a7b1", "subtle": "#8a8f99", "disabled": "#676c76" },
      "neutral": { "200": "#dcdee3", "300": "#c6c9d0", "400": "#a3a7b1", "500": "#8a8f99", "600": "#676c76", "700": "#41454d", "800": "#2e3137", "900": "#18191d" },
      "status": {
        "success": { "fill": "#5ccb9c", "text": "#86d9b5" },
        "warning": { "fill": "#e5b45a", "text": "#ecc77e" },
        "danger":  { "fill": "#ef7d8d", "text": "#ef7d8d" },
        "info":    { "fill": "#6db6e8", "text": "#6db6e8" }
      },
      "chart": ["#7ea6e0", "#b7a3e6", "#72b8e6", "#a99be0", "#e2b860", "#6fcca2"],
      "shadow": "rgba(8, 9, 11, 0.42)"
    },
    "light": {
      "bg": "#f2f1ec", "surface": "#faf9f6", "surface2": "#ebe9e3", "border": "#dcd9d0", "drag": "#e9e6de",
      "accent": "#2f5f9e", "accentHover": "#3a6cad", "onAccent": "#fbfaf7",
      "text": { "primary": "#2a2c30", "secondary": "#41454c", "muted": "#555961", "subtle": "#62666e", "disabled": "#94979d" },
      "neutral": { "200": "#30333a", "300": "#41454c", "400": "#555961", "500": "#62666e", "600": "#94979d", "700": "#d1cdc3", "800": "#e4e1d9", "900": "#efede7" },
      "status": {
        "success": { "fill": "#059669", "text": "#04704f" },
        "warning": { "fill": "#d97706", "text": "#9a4a0a" },
        "danger":  { "fill": "#e11d48", "text": "#b3123a" },
        "info":    { "fill": "#0284c7", "text": "#075985" }
      },
      "chart": ["#2f5f9e", "#7d5bc4", "#2f78ad", "#6a55b8", "#a86d14", "#059669"],
      "shadow": "rgba(60, 52, 36, 0.16)"
    }
  }
}
```

---

## 7. Theme switching (dark / light / system)

```ts
type Mode = 'dark' | 'light' | 'system'

export function applyCalm(mode: Mode) {
  const el = document.documentElement
  el.dataset.theme = 'calm'
  if (mode === 'system') delete el.dataset.mode // CSS @media (prefers-color-scheme) takes over
  else el.dataset.mode = mode
  localStorage.setItem('calm-mode', mode)
}

// call once before first paint (e.g. inline in <head>) to avoid a flash
applyCalm((localStorage.getItem('calm-mode') as Mode) ?? 'system')
```

---

## 8. Measured contrast (WCAG 2.x)

| Mode | Foreground → background | Ratio |
|---|---|---|
| Dark | text-primary `#e8e9ed` → bg | 13.76 |
| Dark | text-primary → surface | 12.35 |
| Dark | text-secondary `#c6c9d0` → surface | 9.04 |
| Dark | text-muted `#a3a7b1` → surface | 6.22 |
| Dark | text-subtle `#8a8f99` → surface | 4.62 |
| Dark | accent `#7ea6e0` → surface | 6.01 |
| Dark | on-accent `#12161d` → accent | 7.27 |
| Dark | success / warning / danger / info → surface | 7.48 / 7.85 / 5.70 / 6.78 |
| Light | text-primary `#2a2c30` → surface | 13.28 |
| Light | text-secondary `#41454c` → surface | 9.15 |
| Light | text-muted `#555961` → surface | 6.68 |
| Light | text-subtle `#62666e` → surface / surface-2 | 5.47 / 4.75 |
| Light | accent `#2f5f9e` → surface / bg | 6.13 / 5.71 |
| Light | on-accent `#fbfaf7` → accent / accent-hover | 6.19 / 5.12 |
| Light | success / warning / danger / info **text** → surface (→ surface-2) | 5.81 / 5.94 / 6.51 / 7.18 (5.03 / 5.15 / 5.64 / 6.23) |
| Light | success / info **fill** → surface (icons and large text only) | 3.58 / 3.89 |

Borders are intentionally soft: 1.28:1 in dark mode and 1.34:1 in light mode against the surface.
They separate areas without adding visual noise. Never rely on a border alone to convey state;
pair it with color or an icon.

---

## 9. Do / don't

- ✅ Use `accent` for exactly one primary action per view. Everything else uses secondary or ghost buttons.
- ✅ Use status colors only for status. Use the light-mode **text** variants for small status text.
- ✅ Prefer the surface steps (`bg` → `surface-2` → `surface`) over borders and shadows for hierarchy.
- ❌ Don't introduce green, or any second saturated hue, as a brand or accent color.
- ❌ Don't use pure `#000` or `#fff` anywhere: not for text, backgrounds or shadows.
- ❌ Don't put accent text on accent fill. Use `on-accent`.
