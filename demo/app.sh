#!/usr/bin/env bash
# Drive one demo person's window: `demo/app.sh <solo|ada|bob> <command…>`,
# for example `demo/app.sh solo status` or `demo/app.sh bob shot bob.png`.

source "$(dirname "$0")/lib.sh"
name=${1:?which window: solo, ada or bob}
shift
as_app "$name" "$@"
