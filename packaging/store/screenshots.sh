#!/bin/bash
set -euo pipefail
swift packaging/store/screenshots.swift "$1" "$2" "$3"
magick mogrify -alpha off -define png:color-type=2 "$2"/{en,zh-Hans}/0[1234].png
