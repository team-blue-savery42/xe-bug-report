#!/bin/sh
# SPDX-License-Identifier: MIT
# Renders docs/architecture/*.d2 to SVG next to each source. Needs d2 (https://d2lang.com).
# The SVGs carry a light and a dark theme and follow the reader's colour scheme.
set -eu
cd "$(dirname "$0")/../docs/architecture"
for source in *.d2; do
    d2 --theme 0 --dark-theme 200 --pad 20 "$source" "${source%.d2}.svg"
done
