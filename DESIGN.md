---
name: thingsvu-tools
description: The label on what arrives from the fab. Claims printed as fields, checks shown as humidity-indicator dots.
colors:
  film: "#c3c7ca"
  film-hi: "#e4e7e9"
  film-lo: "#9ea3a7"
  stock: "#f7f6f1"
  print-white: "#ffffff"
  hic-blue: "#dfe6ee"
  ink: "#151515"
  ink-2: "#3f4043"
  yellow: "#f2c230"
  blue: "#2c63c9"
  pink: "#e48aac"
typography:
  display:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "clamp(3rem, 1.4rem + 6.6vw, 6rem)"
    fontWeight: 800
    lineHeight: 0.9
    letterSpacing: "-0.035em"
    fontVariation: "'wdth' 72"
  headline:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "clamp(2.25rem, 1.3rem + 3.6vw, 4rem)"
    fontWeight: 800
    lineHeight: 0.96
    letterSpacing: "-0.03em"
    fontVariation: "'wdth' 74"
  figure:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "clamp(3rem, 2rem + 3vw, 4.5rem)"
    fontWeight: 800
    lineHeight: 0.9
    letterSpacing: "-0.03em"
    fontVariation: "'wdth' 70"
    fontFeature: "'tnum'"
  title:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "clamp(1.375rem, 1.1rem + 1vw, 1.875rem)"
    fontWeight: 800
    lineHeight: 1.05
    letterSpacing: "-0.015em"
    fontVariation: "'wdth' 78"
  field-value:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "clamp(1.125rem, 0.95rem + 0.6vw, 1.5rem)"
    fontWeight: 700
    lineHeight: 1.1
    letterSpacing: "-0.01em"
    fontVariation: "'wdth' 78"
    fontFeature: "'tnum'"
  lede:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "clamp(1.125rem, 1rem + 0.4vw, 1.3125rem)"
    fontWeight: 400
    lineHeight: 1.45
  body:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "1.0625rem"
    fontWeight: 400
    lineHeight: 1.55
  label:
    fontFamily: "Archivo, Helvetica Neue, Arial, sans-serif"
    fontSize: "0.6875rem"
    fontWeight: 700
    lineHeight: 1.3
    letterSpacing: "0.09em"
    fontVariation: "'wdth' 85"
  mono:
    fontFamily: "JetBrains Mono, ui-monospace, Consolas, monospace"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: 1.5
    letterSpacing: "-0.01em"
rounded:
  hair: "2px"
  label: "3px"
  stamp: "4px"
  dot: "50%"
spacing:
  gutter: "clamp(1rem, 0.6rem + 1.6vw, 1.75rem)"
  label-pad: "clamp(1.25rem, 2.5vw, 2rem)"
  field-x: "clamp(0.75rem, 1.6vw, 1.25rem)"
  section: "clamp(3rem, 7vw, 6rem)"
components:
  label:
    backgroundColor: "{colors.stock}"
    textColor: "{colors.ink}"
    rounded: "{rounded.label}"
    padding: "clamp(1.25rem, 2.5vw, 2rem)"
  field:
    textColor: "{colors.ink}"
    typography: "{typography.field-value}"
    padding: "0.6rem clamp(0.75rem, 1.6vw, 1.25rem)"
  field-caption:
    textColor: "{colors.ink-2}"
    typography: "{typography.label}"
  button-download:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.stock}"
    rounded: "{rounded.label}"
    padding: "0.85rem 1.35rem 0.85rem 1.05rem"
  button-copy:
    backgroundColor: "{colors.yellow}"
    textColor: "{colors.ink}"
    padding: "0 0.95rem"
  button-copy-done:
    backgroundColor: "{colors.blue}"
    textColor: "{colors.print-white}"
  os-tab:
    backgroundColor: "transparent"
    textColor: "{colors.ink}"
    padding: "0.3rem 0.7rem"
  os-tab-selected:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.stock}"
  command-field:
    backgroundColor: "{colors.print-white}"
    textColor: "{colors.ink}"
    typography: "{typography.mono}"
    rounded: "{rounded.label}"
    padding: "0.75rem 0.9rem"
  caution-label:
    backgroundColor: "{colors.yellow}"
    textColor: "{colors.ink}"
    rounded: "{rounded.label}"
    padding: "1rem 1.2rem 1.1rem"
  indicator-card:
    backgroundColor: "{colors.hic-blue}"
    textColor: "{colors.ink}"
    rounded: "{rounded.label}"
    padding: "1.25rem 1.35rem 1.1rem"
  dot-not-run:
    backgroundColor: "{colors.pink}"
    rounded: "{rounded.dot}"
    size: "1.6rem"
  dot-checked:
    backgroundColor: "{colors.blue}"
    rounded: "{rounded.dot}"
    size: "1.6rem"
  verdict-chip:
    backgroundColor: "transparent"
    textColor: "{colors.ink}"
    rounded: "{rounded.hair}"
    padding: "0.15rem 0.5rem"
  verdict-chip-current:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.stock}"
  verdict-stamp:
    textColor: "{colors.blue}"
    rounded: "{rounded.stamp}"
    padding: "0.2rem 0.9rem 0.35rem"
---

# Design System: thingsvu-tools

## Overview

**Creative North Star: "The Label on the Reel"**

The page is the packaging that arrives from the fab: a silver moisture-barrier bag with thermal labels stuck to it. Content never floats on a generic surface. It is printed on label stock, ruled into fields with black hairlines, small caps captions over large values, the way a reel label states part number, revision, and lot. Checks are humidity-indicator dots that have either turned blue or stayed pink. The one warning is a yellow moisture-sensitivity caution label. Barcodes are printed as data, encoded from the real version string.

The register is industrial and literal: dense where a label is dense, quiet on the film between labels. Labels sit slightly askew on the bag (between -2deg and 1.2deg), carry a soft contact shadow, and stay crisp-edged. The world refuses the dark terminal hero and the feature-card grid; claims become fields and checks become dots.

**Key Characteristics:**
- Silver film ground with a fixed sheen and faint noise; label stock for every block of content.
- Field grammar: tiny uppercase caption, large condensed value, hairline rules between.
- Three inks per region: black, yellow, blue. Pink appears only as "not run".
- Labels are slightly rotated physical objects with a layered contact shadow.
- Motion is the indicator turning: pink to blue, once, never back.

## Colors

A cool metallic ground with warm off-white labels and three print inks; colour is state, not decoration.

### Primary
- **Label Black** (`ink`): all text, every rule and border on a label, the download button fill, the selected platform tab, the current verdict chip. The ink the label is printed in.

### Secondary
- **MSL Caution Yellow** (`yellow`): the caution label's ground, the copy control on the tear-off strip, and text selection. Means "read this before acting".
- **Indicator Blue** (`blue`): a check that ran (the turned dot), the "Copied" confirmation, the READY stamp, and the focus ring. Means "checked, done".

### Tertiary
- **Not-Run Pink** (`pink`): only the unturned indicator dot. Means "this check did not run, and the page says so".

### Neutral
- **Barrier Film** (`film`, with `film-hi` and `film-lo` for the sheen gradient): the page ground, a vertical gradient film-hi to film to film-lo with a 115deg highlight band, fixed to the viewport so it never tiles into a seam, plus a 9%-alpha fractal noise crinkle.
- **Thermal Stock** (`stock`): the ground of every label (hero, contents list, traveler, close).
- **Print White** (`print-white`): inset surfaces printed on a label: the command field, the prompt card, the plan excerpt, tool-name tags; also the text on the blue "Copied" state.
- **HIC Card Blue-Grey** (`hic-blue`): the humidity indicator card only.
- **Secondary Ink** (`ink-2`): field captions, notes, footer, platform links, figure captions.

### Named Rules
**The Three Inks Rule.** Any one label carries at most black, yellow, and blue. Pink is not a fourth ink; it exists only inside an unturned dot.

**The Colour Is State Rule.** Blue means a check ran, pink means it did not, yellow means caution. Never use these hues decoratively, and never show a dot as blue for a check that was not run.

## Typography

**Display Font:** Archivo (variable width 62-125%, weight 100-900, self-hosted), falling back to Helvetica Neue, Arial
**Body Font:** Archivo
**Label/Mono Font:** JetBrains Mono (self-hosted), falling back to ui-monospace, Consolas

**Character:** One grotesque, pulled condensed and heavy for anything a label would print large, left at normal width for reading. Mono is reserved for literal machine text: commands, plan excerpts, filenames, the barcode legend.

### Hierarchy
- **Display** (800, width 72%, clamp 3-6rem, line-height 0.9): the product name on the hero label only. The suffix "-tools" drops to weight 400.
- **Headline** (800, width 74%, clamp 2.25-4rem, 0.96): section heads, max 16ch, balanced.
- **Figure** (800, width 70%, clamp 3-4.5rem, 0.9, tabular): one monumental number per region, e.g. "18 → 0".
- **Title** (800, width 78-80%, 1.3125-1.875rem, 1.05): rows in the contents list and steps in the traveler.
- **Field Value** (700, width 78%, clamp 1.125-1.5rem, 1.1, tabular, single line with ellipsis): the value in a field; readouts use 800 at 1.25rem.
- **Lede** (400, clamp 1.125-1.3125rem, 1.45, max 54ch): the paragraph under a section head.
- **Body** (400, 1.0625rem, 1.55, max 62ch).
- **Label** (700, width 85%, 0.6875rem, 0.09em tracking, uppercase, ink-2): field captions. Label titles (Indicator, Caution, strip heading) use the same voice larger: 800, width 78-85%, 0.8125-1.125rem, 0.04-0.08em tracking.
- **Mono** (400, 0.78-0.875rem, -0.01em): commands and plans; the barcode legend runs 0.75rem at 0.32em tracking.

### Named Rules
**The Caption Over Value Rule.** A caption labels a value beside or below it, inside the same ruled field. Small caps text never floats alone above a section heading.

**The Mono Is Literal Rule.** JetBrains Mono only sets text a user could paste or a machine printed. Prose never goes mono.

## Layout

A single centred wrap of 76rem with a fluid gutter (`spacing.gutter`). Sections breathe with `spacing.section` vertical padding; labels are dense inside.

The hero is a two-column grid (1.55fr / 0.8fr): the hero label spans both rows on the left; the indicator card and caution label stack on the right, the indicator dropped by up to 3.5rem so the pieces read as stuck on, not aligned. Hero fields run as a five-column ruled row (0.8 / 1.35 / 1.25 / 0.9 / 0.9fr). The contents list is one label of ruled rows, each a 0.9fr / 1.6fr split (title and printed value left, prose right). The example is a two-column grid (1fr / 1.25fr) with a sticky intro beside the traveler. The close is one centred label, max 44rem.

**Responsive.** At 960px and below every grid collapses to one column: the hero stacks label, indicator, caution; the hero label loses its rotation; the indicator rotates only 0.6deg; the sticky intro becomes static; contents rows stack. At 640px and below: in-page nav links hide (external Docs and GitHub stay); hero fields become a two-column ruled grid with the last field spanning both; the mode list stacks; the download button goes full width; the command field stacks with the copy control below it, full width.

## Elevation & Depth

Depth is physical: labels are paper on film. Every label-type surface (hero label, indicator, caution, contents, traveler, prompt, close) carries the same three-layer contact shadow, and nothing else is lifted. Rules and borders, not shadows, separate content inside a label. The only other depth cue is an inset shadow giving each dot its printed-well feel.

### Shadow Vocabulary
- **Label Contact** (`box-shadow: 0 1px 1px rgba(20,24,28,.18), 0 10px 24px -8px rgba(20,24,28,.35), 0 28px 48px -24px rgba(20,24,28,.3)`): any piece of stock stuck on the film.
- **Dot Well** (`box-shadow: inset 0 1px 2px rgba(0,0,0,.18)`): indicator dots only.

### Named Rules
**The One Shadow Rule.** There is one elevation: stuck on the bag. Do not add hover lifts, offset shadows, or a second shadow strength.

## Shapes

Crisp, nearly square corners: 3px on labels, buttons, the command field, and the tab set; 2px on small printed chips and tags; 4px on the rubber stamp; circles only for dots. Borders are 1.5px ink on label outlines and controls, 1px ink between fields and rows, 1px ink-2 on inset tags, 3px blue on the stamp. The tear-off strip is marked by a 2px dashed ink top rule. The caution label's mark is a solid ink triangle drawn with clip-path. Rotation is part of the form: labels sit between -2deg and 1.2deg.

## Components

### Labels (cards)
Thermal stock sheets stuck on the film. Stock ground, 3px corners, Label Contact shadow, 1.5px ink outline on hero and close labels, slight rotation. Interior is ruled into a head, a field row, an action area, a barcode, and a tear-off strip.

### Fields
- **Style:** caption (Label type, ink-2) stacked over a value (Field Value type), 0.6rem by fluid horizontal padding, separated by 1px ink rules; the field row is closed top and bottom with 1.5px rules.
- **Readout variant:** the same grammar in a bordered 1px row inside a traveler step, values at 800 weight, tabular.

### Buttons
- **Download (primary):** ink fill, stock text, 3px corners, download glyph as inline SVG at 1.4rem, label 700 1.125rem with the filename beneath in mono 0.8125rem at 78% opacity. Press: scale 0.97 over 140ms with the strong ease-out. Hover (fine pointers only): fill lightens slightly. A smaller variant closes the page.
- **Copy:** yellow fill, ink text, joined to the command field by a 1.5px ink rule. Done: blue fill, white text, label reads "Copied" for 1.8s. Fallback selects the command and reads "Press Ctrl+C".
- **Text link:** ink, 1px underline offset 0.2em, thickening to 2px on hover.

### Platform Tabs
A segmented set: 1.5px ink outline, 3px corners, 1.5px ink dividers, 0.8125rem 600. Selected tab is ink fill with stock text. Arrow keys move between tabs.

### Command Field
Print-white inset with 1.5px ink outline and 3px corners; mono command scrolls horizontally on one line; copy control sits flush on the right (below it on phones).

### Indicator Card (signature)
HIC blue-grey card, slightly rotated, uppercase condensed title, an ordered list of dots each with a check name, and a key explaining blue as checked and pink as "not run, and said so".

### Indicator Dot (signature)
A 1.6rem circle (0.85rem in the key) with a 1.5px ink ring and an inset well. Pink fill; a blue disc grows from the centre to 72% as the registered `--on` property goes 0 to 1. **Motion:** the dot turns over 520ms on `cubic-bezier(0.23, 1, 0.32, 1)`. Hero dots turn in sequence once (500ms, then every 380ms); traveler dots turn 120ms after their step enters the upper 65% of the viewport, and stay turned. With reduced motion, dots are shown turned with no transition.

### Caution Label (signature)
Yellow ground, 1.5px ink outline, 3px corners, contact shadow, rotated -1.6deg (0.9deg for the in-flow variant). Title is uppercase condensed 800 with a solid ink triangle; body 0.9375rem. One per region at most.

### Verdicts and Stamp
Verdict chips: uppercase condensed 800, 1.5px ink outline, 2px corners, the current verdict inverted to ink. The final verdict is a rubber stamp: 3px blue outline and blue type, condensed 800 at display size, rotated -2deg, with a small caption.

### Traveler
The route card that rides with a job: one label of ruled steps, each a dot beside a title, prose, optional plan excerpt in mono on print-white, readouts or a figure, and tool names as small mono tags.

### Navigation
Wordmark at 800, width 75%, with "-tools" at 500; nav links 0.9375rem 500, no underline until hover. Focus everywhere is a 2px blue outline offset 3px.

## Do's and Don'ts

### Do:
- **Do** put every block of content on label stock (`stock`) with the Label Contact shadow, and let the film show between labels.
- **Do** state claims as fields: a small uppercase caption (0.6875rem, 0.09em) over a large condensed value, ruled with ink hairlines.
- **Do** show every check as an indicator dot: blue only when it ran, pink when it did not, with the key nearby.
- **Do** keep one yellow caution label per region for the honest warning.
- **Do** tilt labels slightly (between -2deg and 1.2deg) on wide screens and straighten the hero label below 960px.
- **Do** drive the one motion, the dot turning, with `cubic-bezier(0.23, 1, 0.32, 1)` over 520ms, and show the end state at once under reduced motion.
- **Do** encode barcodes from real data (the version string) rather than drawing decorative bars.

### Don't:
- **Don't** use a dark terminal hero or a grid of feature cards.
- **Don't** add a fourth ink to a label or use pink for anything except a check that did not run.
- **Don't** turn a dot back, or show a dot as checked for a check that was not run.
- **Don't** add a second shadow strength, hover lifts, or offset shadows.
- **Don't** set prose in JetBrains Mono, or set commands in Archivo.
- **Don't** place uppercase captions above section headings as kickers; captions belong to fields.
