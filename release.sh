#!/bin/sh
# Готовит выпуск в dist/release: подписанные и заверенные Apple архивы и update.json, по которому
# установленные приложения узнают о новой версии. Затем `--publish [файл с описанием]` выкладывает
# готовое на GitHub. Профиль для заверения: xcrun notarytool store-credentials.
set -eu
cd "$(dirname "$0")"
profile=${NOTARY_PROFILE:-kotuke-notary}
repo=kotuke/tomo-lipu
out=dist/release

if [ "${1-}" = --publish ]; then
    version=$(plutil -extract version raw -o - "$out/update.json")
    git fetch -q origin main
    # Тег встанет на main, поэтому там должен быть тот самый код.
    [ -z "$(git status --porcelain)" ] && git diff --quiet HEAD origin/main && [ "0.1.$(cat build-number)" = "$version" ] || {
        echo "Код отличается от main или от собранной версии $version." >&2
        exit 1
    }
    if [ -n "${2-}" ]; then set -- --notes-file "$2"; else set -- --generate-notes; fi
    exec gh release create "v$version" "$out/Leko.zip" "$out/Nimi.zip" "$out/Pona.zip" "$out/update.json" \
        --repo "$repo" --target main --title "Tomo Lipu $version" "$@"
fi

[ -f google-client.json ] || { echo "Нет google-client.json: выпуск остался бы без Google." >&2; exit 1; }
TIMESTAMP=--timestamp ./bundle.sh
version=$(plutil -extract CFBundleShortVersionString raw -o - dist/Leko.app/Contents/Info.plist)
rm -rf "$out"
mkdir -p "$out"

prepare() {
    ditto -c -k --keepParent "dist/$1.app" "$out/$1.zip"
    xcrun notarytool submit "$out/$1.zip" --keychain-profile "$profile" --wait >"$out/$1.log" 2>&1
    grep -q 'status: Accepted' "$out/$1.log" || { cat "$out/$1.log" >&2; return 1; }
    xcrun stapler staple -q "dist/$1.app"
    spctl -a "dist/$1.app"
    # Отметка Apple вложена в приложение, поэтому архив нужен новый.
    rm "$out/$1.zip" "$out/$1.log"
    ditto -c -k --keepParent "dist/$1.app" "$out/$1.zip"
}
prepare Leko & leko=$!
prepare Nimi & nimi=$!
prepare Pona & pona=$!
# По одному в строке: так set -e остановит выпуск, если не вышло любое из трёх.
wait "$leko"
wait "$nimi"
wait "$pona"
printf '{"version":"%s"}\n' "$version" >"$out/update.json"

echo "Готово: $out, версия $version. После commit в main: $0 --publish"
