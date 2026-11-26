# Slice 2 notes: provider router, quota tracker, vault, agent loop

## Free-tier seed data (research date 2026-11-25): every number is editable and unverified
- Gemini: Google no longer publishes a fixed free-tier table (limits are per project, visible only in AI Studio). Model ids and the 15/5 RPM and 20 RPD figures come from one third-party measurement (2026-10-25); the other daily figures are placeholders.
- Groq: per-model limits from a secondary source quoting console.groq.com/docs/rate-limits.
- OpenRouter `:free`: 20 RPM, 50 RPD (1000 with credits), secondary sources. The daily cap may be shared across all :free models.
- Mistral free "Experiment": 2 RPM, 500K TPM, secondary source.
- Cerebras: its own docs say there is NO renewing free tier (only $5 trial credits). Seeded disabled.
- Not seeded (could not verify): GitHub Models, NVIDIA NIM, others. Add via "+ Add Custom Provider".
- Seeded rows have verified = 0 and a source note; the UI shows "unverified limits" until you edit them.

## Decisions you may want to veto
1. Seeds are inserted per seed_id on every launch; deleting a seeded account is remembered (kv seed.deleted.*).
2. A 429 with no retry hint cools a model for min(time to window reset, 1 hour), not a day.
3. Failover also happens on auth errors (10 min cooldown) and 5xx/transport errors (2 min), never after text has started streaming.
4. Keyring service is `conduit` (default profile) or `conduit-<profile>`, so a CONDUIT_PROFILE=dev preview cannot read real keys.
5. workspaces.verify_cmd still defaults to `cargo test && pnpm build` (uses &&). Slice 3 must replace it with argv lists run without a shell.
