---
name: blablador-limits
description: How Blablador's rate limits work, what a 429 means and how to pick a model that will not be throttled. Use when a request is refused, when asking how many requests are allowed, what a model costs, whether Blablador is free, or why one model is slower to accept work than another.
---

# Blablador rate limits

Blablador is run by Forschungszentrum Jülich. Limits are **requests per time window**, counted per API key
**and per exact model string**. There is no token-per-minute limit, no spend, and nothing to buy.

Check the current table before quoting a number — these change:
<https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_rate_limits>

## The part people get wrong

The limit is looked up by **the exact `model` string sent**. A name that matches no published entry falls
into `default`, which is the lowest limit of all. The descriptive names shown in the web interface — things
like `90 - Kimi-K3 1M on Juwels Booster` — are not the API names, so sending one lands in `default`.

**Use the aliases** (`alias-fast`, `alias-large`, `alias-code`, `alias-huge`, `alias-embeddings`,
`alias-ocr`, `alias-clef`) or a full published id. A request with no `model` field, or with a body that does
not parse, also counts against `default`.

## Rough shape of the limits (verified December 2026)

Per 60-second window, for an external user; internal and elevated users get more:

| Model | External | Internal |
| --- | --- | --- |
| `alias-embeddings`, `alias-qwen3-8b-embeddings` | 200 | 240 |
| `alias-fast`, `alias-eve`, `deepseek-v4.1-flash-at-hzdr`, `faster-whisper-large-v3` | 60 | 100 |
| `alias-code`, `alias-large` | 40 | 60 |
| `alias-huge` | 30 | 40 |
| `alias-ocr` | 10 | 20 |
| `alias-clef` | 1000 | 1000 |
| anything else (`default`) | 20 | 40 |

Categories: **external** is everyone by default; **internal** is a request whose source address is
`@fz-juelich.de`; **elevated** is for services with availability requirements; **degraded** is one request
per window for an account that has been throttled deliberately. Category changes are cached for about five
minutes. A client cannot read its own category from the API — if it matters, ask the operators.

## When a request is refused

A request over the limit gets **HTTP 429** with a `Retry-After` header saying how many seconds to wait.
Each violation also throttles that model for that key: 60 seconds the first time, then 120 seconds for every
further violation, and the violation count clears after two minutes without one.

What to do, in order:

1. Wait what `Retry-After` says. Do not retry faster — it extends the throttle.
2. Switch to a model with a higher limit if the work allows it (`alias-fast` over `alias-huge`).
3. Check the `model` string is a published name. Falling into `default` is the most common cause.
4. For sustained heavy use, talk to the operators **before** running it, not after being throttled.

## What cannot be known from the API

**There are no quota headers.** Blablador returns no `X-RateLimit-Remaining` or equivalent — only
`Retry-After`, and only on a refusal. So nothing can truthfully report "N requests left". A client can
report only the refusals it has seen itself, and even that is a partial picture: one key is often shared
between several clients, so other programs may be spending the same budget.

Treat any tool that claims to show remaining Blablador quota as mistaken.

## Cost

Blablador does not charge for use, and the rate-limit documentation says nothing about billing. Where a
tool shows a "commercial equivalent" figure, that is a comparison with what commercial providers charge for
a similar number of tokens — it is not a bill, not an amount owed, and not a Blablador price.
