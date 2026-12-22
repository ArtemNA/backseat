#!/usr/bin/env bash
# Points the SourceForge mirror at a stable release that is already on GitHub. The release's
# files get there by themselves: SourceForge's GitHub integration (a webhook of the
# repository) copies every published release into a folder of its tag. This waits until the
# mirror really serves the installer and then puts latest.json, which the app asks when
# GitHub does not answer (crates/backseat-core/src/update.rs), into the mirror's root.
#
# mirror.yml runs it after every release; by hand (Git Bash, needs gh) when that failed:
#   SOURCEFORGE_USER=<login> tools/publish-mirror.sh v1.0.0
#
# FILES=1 uploads the release's files too, for one the integration missed.
# SOURCEFORGE_KEY_FILE=<file>: the SSH key, else the one ssh finds by itself.
# DRY_RUN=1 prepares and checks the files and stops before the upload.
set -euo pipefail

PROJECT=backseat
REPO=ArtemNA/backseat
HOST=frs.sourceforge.net
# https://sourceforge.net/p/forge/documentation/SSH%20Key%20Fingerprints/ (ED25519, read 2026-12-22)
HOST_KEY=SHA256:209BDmH3jsRyO9UeGPPgLWPSegKmYCBIya0nR/AWWCY
DOWNLOADS="https://downloads.sourceforge.net/project/$PROJECT"
# A new file takes a while to reach the mirrors.
TRIES=${TRIES:-80}
PAUSE=${PAUSE:-15}

tag=${1:?usage: publish-mirror.sh v<version>}
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a stable release: $tag" >&2; exit 1; }
latest=$(gh release view --repo "$REPO" --json tagName --jq .tagName)
# An older one would take the mirror's latest.json back.
[[ $tag == "$latest" ]] || { echo "$tag is not the latest release ($latest)" >&2; exit 1; }

public="$(cd "$(dirname "$0")/.." && pwd)/crates/backseat-core/update-key.pub"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/$tag"
gh release download "$tag" --repo "$REPO" --dir "$work/$tag"
gh release view "$tag" --repo "$REPO" --json tagName,body --jq '{version: (.tagName | ltrimstr("v")), notes: .body}' > "$work/latest.json"

cd "$work/$tag"
sha256sum -c SHA256SUMS.txt
base64 -d SHA256SUMS.txt.sig > "$work/sig"
openssl pkeyutl -verify -rawin -pubin -inkey "$public" -in SHA256SUMS.txt -sigfile "$work/sig"
setup="backseat-setup-${tag#v}.exe"
sum=$(sha256sum "$setup" | cut -d' ' -f1)
cd "$work"
echo "ready: $(ls "$tag" | tr '\n' ' ')"
if [[ -n ${DRY_RUN:-} ]]; then cat latest.json; exit 0; fi

: "${SOURCEFORGE_USER:?set SOURCEFORGE_USER}"
ssh-keyscan -T 20 -t ed25519 "$HOST" > known_hosts || true
[[ $(ssh-keygen -lf known_hosts 2> /dev/null | awk '{ print $2 }') == "$HOST_KEY" ]] || { echo "$HOST did not answer, or not with its published key" >&2; exit 1; }
options=(-b - -o BatchMode=yes -o StrictHostKeyChecking=yes -o "UserKnownHostsFile=$work/known_hosts")
[[ -n ${SOURCEFORGE_KEY_FILE:-} ]] && options+=(-o IdentitiesOnly=yes -i "$SOURCEFORGE_KEY_FILE")
upload() { sftp "${options[@]}" "$SOURCEFORGE_USER@$HOST"; }

root="/home/frs/project/$PROJECT"
if [[ -n ${FILES:-} ]]; then
  {
    echo "-mkdir $root/$tag" # there already when the upload is repeated
    for file in "$tag"/*; do echo "put \"$file\" \"$root/$file\""; done
  } | upload
fi

for ((try = 1; ; try++)); do
  if curl -fsSL -m 120 -A "$PROJECT-mirror-check" -o check.exe "$DOWNLOADS/$tag/$setup" && echo "$sum  check.exe" | sha256sum -c --status &&
    curl -fsSL -m 60 -A "$PROJECT-mirror-check" -o check.sig "$DOWNLOADS/$tag/SHA256SUMS.txt.sig" && cmp -s check.sig "$tag/SHA256SUMS.txt.sig"; then break; fi
  if ((try >= TRIES)); then echo "the mirror does not serve $setup yet; latest.json left as it was, run this again later (FILES=1 uploads the files too)" >&2; exit 1; fi
  sleep "$PAUSE"
done
echo "the mirror serves $setup"

echo "put latest.json $root/latest.json" | upload
echo "done: https://sourceforge.net/projects/$PROJECT/files/$tag/"
