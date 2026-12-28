# Security

**Found a security problem?** Please don't open an issue. Use [*Report a vulnerability*](../../security/advisories/new), which only the owner can read. Leave out your town, user name and other private details.

This is a one-person hobby project, so an answer may take a week or two. There is no reward.

**Supported versions:** only the newest version on the `main` branch gets fixes. To update, run `git pull` and `./install.sh`.

**What counts:** for example, a website, a weather service, a sound, a window or a notification that makes a plugin run something, read a file it shouldn't, or tell others about you. The plugins run as you and are not in a sandbox. Someone who already controls your user account, or a script you give to `tools/fakedeck`, can do all they could.

The libraries are checked for known holes every Monday (`.github/workflows/audit.yml`).
