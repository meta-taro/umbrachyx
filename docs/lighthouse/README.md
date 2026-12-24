# Landing page: Lighthouse and axe

Measurements of the landing page (`site/`), English and Japanese top pages.

- **Lighthouse** 12 (`pnpm dlx lighthouse@12`), headless Chrome 159 on an
  Apple-silicon laptop, categories performance, accessibility,
  best-practices and SEO. Mobile is Lighthouse's default (emulated phone,
  throttled); desktop is `--preset=desktop`. Three runs each; the table
  gives the median and the three runs in brackets.
- **axe-core** 4.14.1 (`@axe-core/cli`), tags `wcag2a`, `wcag2aa`,
  `wcag21a`, `wcag21aa`, `wcag22aa` and `best-practice`. Counts are rules
  violated, by impact; each rule here had one element.

Every run's JSON is kept, gzipped (`*.report.json.gz`); the middle run's
HTML report is kept beside it. A JSON report opens in the
[Lighthouse viewer](https://googlechrome.github.io/lighthouse/viewer/).
The axe output is in [`../a11y/`](../a11y/).

## 2026-12-25, Google Analytics after load: the live site

The live site once Google Analytics was fetched only after the page's
`load` event, when the browser is idle (`develop` at 9f4b7d7), measured
the same way. The previous live run, with the script fetched from the
head, is the one in `2026-12-25-after-live/`. A capture of the
network on both pages showed `gtag/js` fetched after `load` and a
`google-analytics.com/g/collect` request with `en=page_view`, so page
views are still counted.

| page | form factor | performance | accessibility | best practices | SEO |
|---|---|---|---|---|---|
| en | mobile | 96 (100/95/96) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| en | desktop | 99 (99/98/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | mobile | 93 (93/93/96) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | desktop | 99 (93/100/99) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |

| page | critical | serious | moderate | minor | rules |
|---|---|---|---|---|---|
| en | 0 | 0 | 0 | 0 | |
| ja | 0 | 0 | 0 | 0 | |

Mobile medians against the previous live run (script fetched from the
head) and the live run before analytics:

| page | metric | before analytics | analytics from the head | analytics after load |
|---|---|---|---|---|
| en | largest contentful paint | 1,080 ms | 2,581 ms | 1,164 ms |
| en | total blocking time | 0 ms | 257 ms | 221 ms |
| ja | largest contentful paint | 1,053 ms | 3,429 ms | 1,248 ms |
| ja | total blocking time | 0 ms | 82 ms | 215 ms |

The largest paint is back to about where it was. What remains is the
script's own work on the main thread (Google Tag Manager, 154 to 343 ms
on mobile), which Lighthouse still counts as blocking time because it
runs inside the measured window.

## 2026-12-25, before: the live site

`https://meta-taro.github.io/umbrachyx/` and `.../ja/`, as published from
`develop` at the time.

| page | form factor | performance | accessibility | best practices | SEO |
|---|---|---|---|---|---|
| en | mobile | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| en | desktop | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | mobile | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | desktop | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |

| page | critical | serious | moderate | minor | rules |
|---|---|---|---|---|---|
| en | 0 | 1 | 0 | 1 | `scrollable-region-focusable` (serious, the command block), `empty-table-header` (minor) |
| ja | 0 | 1 | 0 | 1 | the same two |

## 2026-12-25, after: served locally

The pages as committed on `feat/lp-seo`, served by
`python3 -m http.server --bind 127.0.0.1` from `site/` on the same laptop,
measured the same way. Served from 127.0.0.1, the analytics loader does
not run (it loads only on the published host), so these numbers do not
include Google Analytics, and a local server has no CDN or HTTPS. **The
live site is to be measured again once this is published**, and those
are the numbers to compare with the "before" ones.

| page | form factor | performance | accessibility | best practices | SEO |
|---|---|---|---|---|---|
| en | mobile | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| en | desktop | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | mobile | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | desktop | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |

| page | critical | serious | moderate | minor | rules |
|---|---|---|---|---|---|
| en | 0 | 0 | 0 | 0 | |
| ja | 0 | 0 | 0 | 0 | |
