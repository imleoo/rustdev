# Compatibility matrix (0.2.0 #12)

RustDev does not interfere with how an AI tool signs in: whether the CLI on your computer uses an API key, a gateway or a subscription is up to the CLI. But whether "take over / attach to a tool from the phone" actually works depends on how that tool behaves in that configuration. This matrix records only what has been **tested**: each cell gets "version + date + pass/fail"; untested cells stay empty.

What is tested: for each tool × configuration, run through "host discovers → take over (or attach) → phone can see and type, conversation history is complete".

## claude

| Configuration | Version | Date | Result | Notes |
|---|---|---|---|---|
| API key (ANTHROPIC_API_KEY) | | | | |
| Gateway (ANTHROPIC_BASE_URL points at a proxy) | | | | |
| Third-party model (Bedrock / Vertex / Foundry) | | | | |

## codex

| Configuration | Version | Date | Result | Notes |
|---|---|---|---|---|
| ChatGPT account (subscription) | | | | |
| API key | | | | |

## codebuddy

| Configuration | Version | Date | Result | Notes |
|---|---|---|---|---|
| Default sign-in | | | | |

## agy

| Configuration | Version | Date | Result | Notes |
|---|---|---|---|---|
| Default sign-in | | | | agy has no reliable session mapping: listed only, cannot be taken over (see Session-Takeover) |

## How to record

For each cell tested, fill in the tool version (`claude --version` and so on), date, pass/fail, and the symptom if it failed. Then copy the conclusion to item 12 of 0.2.0 in [Competitive-Roadmap](Competitive-Roadmap).
