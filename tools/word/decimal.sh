#!/usr/bin/env bash
# Has Word lay out the documents named, from WSL, and writes next to each
# (NAME.decimal.json) Word's decimal symbol and, for each table cell, its
# text and where in points each "." and "," of it and its last character stand
# on the page, read from the glyph runs of the XPS file Word exported
# (decimal.ps1). The XPS file is removed.
#
#   tools/word/decimal.sh corpus/r/decimal.docx
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
PS=/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe
limit=${TABELLION_WORD_TIMEOUT:-300}
wintemp=$("$PS" -NoProfile -Command '[IO.Path]::GetTempPath()' | tr -d '\r')
for f in "$@"; do
  name=$(basename "$f" .docx)
  dir="$(wslpath -u "$wintemp")tabellion-decimal-$(date +%s%N)"
  mkdir -p "$dir"
  for s in Word.psm1 decimal.ps1; do { printf '\xEF\xBB\xBF'; cat "$here/$s"; } > "$dir/$s"; done
  cp "$f" "$dir/"
  w() { wslpath -w "$dir/$1"; }
  timeout "$limit" "$PS" -NoProfile -ExecutionPolicy Bypass -File "$(w decimal.ps1)" \
    -Out "$(w report.json)" -PidFile "$(w word.pid)" -Xps "$(w out.xps)" -File "$(w "$name.docx")" >/dev/null 2>"$dir/stderr"
  status=$?
  if [ $status -eq 124 ] && [ -f "$dir/word.pid" ]; then
    pid=$(tr -dc 0-9 < "$dir/word.pid")
    "$PS" -NoProfile -Command "Stop-Process -Id $pid -Force" >/dev/null 2>&1
    echo "$name: timeout after ${limit}s" >&2
  elif [ -f "$dir/report.json" ]; then
    sed '1s/^\xEF\xBB\xBF//' "$dir/report.json" | tr -d '\r' > "$dir/report.clean.json"
    if [ -f "$dir/out.xps" ]; then
      python3 -I "$here/decimal.py" "$dir/report.clean.json" "$dir/out.xps" > "$(dirname "$f")/$name.decimal.json"
    else
      cp "$dir/report.clean.json" "$(dirname "$f")/$name.decimal.json"
    fi
    echo "$(dirname "$f")/$name.decimal.json"
  fi
  cat "$dir/stderr" >&2
  [ -n "${TABELLION_KEEP_XPS:-}" ] && [ -f "$dir/out.xps" ] && cp "$dir/out.xps" "$TABELLION_KEEP_XPS"
  rm -rf "$dir"
done
