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

## 2026-12-25, after: the live site

The same two URLs once the changes were published (`develop` at
086298e), measured the same way as "before". Google Analytics now loads.

| page | form factor | performance | accessibility | best practices | SEO |
|---|---|---|---|---|---|
| en | mobile | 92 (60/92/100) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| en | desktop | 99 (99/99/99) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | mobile | 91 (91/91/97) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |
| ja | desktop | 99 (99/99/99) | 100 (100/100/100) | 100 (100/100/100) | 100 (100/100/100) |

| page | critical | serious | moderate | minor | rules |
|---|---|---|---|---|---|
| en | 0 | 0 | 0 | 0 | |
| ja | 0 | 0 | 0 | 0 | |

**What went down is performance, and it is the analytics.** The largest
paint is the headline's text, so nothing waits on a download of its own;
on mobile its render delay grew, and the median largest contentful paint
went from about 1.1 s to 2.6 s (English) and 3.4 s (Japanese).
Google Tag Manager's script (187 KB transferred) is the only third party
and the only new script, and it used 106 to 372 ms of the main thread on
mobile. Total blocking time on mobile has a median of 257 ms (English)
and 82 ms (Japanese), against 0 before, and was 4.1 s in the worst
English run. Desktop lost one
point: largest paint about 0.24 s to 0.9–1.0 s.

## Side by side (medians)

| page | form factor | before, live | after, local (no analytics) | after, live |
|---|---|---|---|---|
| en | mobile | 100 / 100 / 100 / 100 | 100 / 100 / 100 / 100 | 92 / 100 / 100 / 100 |
| en | desktop | 100 / 100 / 100 / 100 | 100 / 100 / 100 / 100 | 99 / 100 / 100 / 100 |
| ja | mobile | 100 / 100 / 100 / 100 | 100 / 100 / 100 / 100 | 91 / 100 / 100 / 100 |
| ja | desktop | 100 / 100 / 100 / 100 | 100 / 100 / 100 / 100 | 99 / 100 / 100 / 100 |
| axe (critical / serious / moderate / minor), en and ja | | 0 / 1 / 0 / 1 | 0 / 0 / 0 / 0 | 0 / 0 / 0 / 0 |

Scores are performance / accessibility / best practices / SEO.
