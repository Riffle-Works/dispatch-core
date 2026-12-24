#!/bin/sh
# Refuses an image that holds a secret, before it is pushed where anyone can
# download it. Looks in every layer, so a file a later step deleted still
# counts. Prints the files it stops on, never what is in them.
#
#   deploy/check-image.sh <image>
set -eu

image=${1:?usage: check-image.sh <image>}
work=$(mktemp -d)
trap 'chmod -R u+rwX "$work" && rm -rf "$work"' EXIT

docker save "$image" | tar -x -C "$work"
mkdir "$work/found"
# Whole tokens at their real lengths: a program that knows what a token looks
# like (`gh` does) holds the prefix, and that alone is no secret.
tokens='(^|[^A-Za-z0-9_])(gh[pousr]_[A-Za-z0-9]{36}|ghs_[A-Za-z0-9_-]+\.[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{20,}|github_pat_[A-Za-z0-9]{22}_[A-Za-z0-9]{59}|sk-ant-[a-z]+[0-9]{2}-[A-Za-z0-9_-]{80,}|npm_[A-Za-z0-9]{36})([^A-Za-z0-9_]|$)'
layers=0
for blob in $(find "$work" -type f -size +0 ! -name '*.json'); do
    tar -tf "$blob" > /dev/null 2>&1 || continue
    layers=$((layers + 1))
    layer="$work/layer"
    mkdir "$layer"
    tar -xf "$blob" -C "$layer" --no-same-owner --no-same-permissions --exclude='dev/*'
    chmod -R u+rwX "$layer"
    {
        find "$layer" -type f \( -name '.env' -o -name '.env.*' -o -name 'id_rsa' -o -name 'id_ed25519' \
            -o -name '*.p12' -o -name '*.p8' -o -name '.netrc' -o -name '.git-credentials' \
            -o -name 'auth.json' -o -name 'cloud.env' -o -path '*/.docker/config.json' \)
        grep -rlaE "$tokens" "$layer" || true
    } | sed "s|^$layer||" >> "$work/found/files"
    rm -rf "$layer"
done
[ "$layers" -gt 0 ] || { echo "check-image: read no layers of $image" >&2; exit 1; }
docker inspect "$image" --format '{{json .Config.Env}}' | grep -qE "$tokens" &&
    echo "(the image's environment)" >> "$work/found/files"
if [ -s "$work/found/files" ]; then
    echo "check-image: $image may hold a secret in:" >&2
    sort -u "$work/found/files" >&2
    exit 1
fi
echo "check-image: no secrets in $layers layers of $image"
