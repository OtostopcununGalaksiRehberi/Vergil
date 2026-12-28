## Summary

Briefly describe what this PR changes and why.

## Related Issue

Fixes # (if applicable)

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Documentation / Community files
- [ ] Refactor / Test improvement

## Verification Checklist

- [ ] `node --check desktop/ui/app.js` passed (if desktop UI changed)
- [ ] `cd desktop/src-tauri && cargo test` passed
- [ ] `cd desktop/src-tauri && cargo clippy --all-targets -- -D warnings` passed with 0 warnings
- [ ] `cd android && ./gradlew :app:testDebugUnitTest --no-daemon` passed (or `.\gradlew.bat` on Windows)
- [ ] Updated `docs/api-v1.md` and/or READMEs if user-facing behavior or API contracts changed

## Security & Public-Repo Hygiene Checklist

- [ ] No personal data, local usernames/paths, real Tailscale domains, Bearer tokens, API keys, or secrets are included anywhere in this PR
- [ ] Desktop UI changes use `textContent`-only DOM updates (no untrusted `innerHTML`)
- [ ] No hardcoded personal workflow paths or unvalidated shell execution introduced
