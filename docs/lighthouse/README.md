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
