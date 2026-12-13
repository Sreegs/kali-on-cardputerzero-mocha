#!/usr/bin/env bash
# Appended to both the live deploy and OTA hooks. Only dual-boot installations
# with the exact original grant should change. Leave local edits alone.
(
    set -eu
    helper=cz-boot-stock
    rule=/etc/sudoers.d/$helper
    [[ -f "$rule" && ! -L "$rule" ]] || exit 0
    legacy="%sudo ALL=(root) NOPASSWD: /usr/bin/$helper, /usr/local/bin/$helper"
    printf '%s\n' "$legacy" | cmp -s - "$rule" || exit 0

    tmp="$(mktemp "$rule.XXXXXX")"
    trap 'rm -f "$tmp"' EXIT
    printf '%%sudo ALL=(root) CWD=/ NOPASSWD: NOSETENV: /usr/bin/%s "", /usr/local/bin/%s ""\n' \
        "$helper" "$helper" > "$tmp"
    chmod 0440 "$tmp"
    visudo -cqf "$tmp"
    mv -f "$tmp" "$rule"
)
