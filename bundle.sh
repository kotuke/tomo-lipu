#!/bin/sh
# Собирает dist/Leko.app, dist/Nimi.app и dist/Pona.app. Выпуск для всех делает release.sh.
# С `--install` ставит их в /Applications вместо прежних. Проверяй сборку только там: вторая копия
# в другой папке путает Dock, а запускается вместо настоящей.
# Для иконок нужен Xcode 27 или новее: в них есть преломление.
set -eu
cd "$(dirname "$0")"

install=
case "${1-}" in
    "") ;;
    --install) install=1 ;;
    *) echo "Неизвестный ключ: $1" >&2; exit 1 ;;
esac

min_macos=13.0
export MACOSX_DEPLOYMENT_TARGET=$min_macos
cargo build --release -p leko -p nimi -p pona

# Номер растёт с каждой сборкой, чтобы обновление было видно в About. Записан до упаковки:
# после сбоя на полпути он не повторится у другой сборки.
build=$(($(cat build-number) + 1))
echo "$build" >build-number
version=0.1.$build

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# С подписью Developer ID разрешения macOS переживают замену приложения, и только с ней оно
# обновляется само: чужую подпись shelf/src/updates.rs не примет. Метку времени Apple просим лишь для
# выпуска: без сети она недоступна.
team=88VB25X5UW
identity=$(security find-identity -v -p codesigning | sed -n "s/.*) \([0-9A-F]\{40\}\) \"Developer ID Application: .*($team)\"/\1/p" | head -1)
if [ -n "$identity" ]; then
    sign="--sign $identity --options runtime --entitlements bundle.entitlements ${TIMESTAMP:---timestamp=none}"
else
    echo "Нет сертификата Developer ID: подпись локальная, обновляться такие приложения не будут." >&2
    sign="--sign -"
fi

bundle() {
    name=$1
    bin=$2
    # Формат, который приложение открывает и сохраняет. Ранг Alternate: программой по умолчанию
    # для чужих файлов оно себя не назначает.
    format=$3
    type=$4
    # Имя в русской macOS: в Dock, Finder и строке меню.
    russian=$5
    # Другие форматы.
    also=
    for other in ${7:-}; do
        also="$also<string>$other</string>"
    done
    russian_format=$6
    app="dist/$name.app"
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "target/release/$bin" "$app/Contents/MacOS/$name"
    cp LICENSES/* "$app/Contents/Resources/"
    # Заметки живут только на этом Mac, ключ Google им не нужен.
    if [ "$name" = Pona ]; then
        :
    elif [ -f google-client.json ]; then
        install -m 644 google-client.json "$app/Contents/Resources/"
    else
        echo "Нет google-client.json: $name не сможет работать с Google." >&2
    fi
    # Пути полные: actool работает через общую фоновую службу, и рабочая папка у неё бывает чужая.
    xcrun actool "$PWD/icons/$name.icon" --compile "$PWD/$app/Contents/Resources" --app-icon "$name" \
        --platform macosx --minimum-deployment-target "$min_macos" \
        --output-partial-info-plist "$tmp/$bin.plist" >"$tmp/actool.log" || { cat "$tmp/actool.log"; exit 1; }
    cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>$name</string>
    <key>CFBundleDisplayName</key><string>$name</string>
    <key>CFBundleExecutable</key><string>$name</string>
    <key>CFBundleIdentifier</key><string>app.$bin.$name</string>
    <key>CFBundleIconFile</key><string>$name</string>
    <key>CFBundleIconName</key><string>$name</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>LSHasLocalizedDisplayName</key><true/>
    <key>LSMinimumSystemVersion</key><string>$min_macos</string>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key><string>$format</string>
            <key>CFBundleTypeRole</key><string>Editor</string>
            <key>LSHandlerRank</key><string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array><string>$type</string>$also</array>
        </dict>
    </array>
    <key>NSAppleEventsUsageDescription</key>
    <string>$name asks Pages to convert a copy of its files so it can open them.</string>
    <key>NSFileProviderDomainUsageDescription</key>
    <string>$name shows your documents in iCloud Drive and saves changes to the ones you open.</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
    mkdir "$app/Contents/Resources/en.lproj" "$app/Contents/Resources/ru.lproj"
    cat >"$app/Contents/Resources/en.lproj/InfoPlist.strings" <<STRINGS
"CFBundleName" = "$name";
"CFBundleDisplayName" = "$name";
STRINGS
    cat >"$app/Contents/Resources/ru.lproj/InfoPlist.strings" <<STRINGS
"CFBundleName" = "$russian";
"CFBundleDisplayName" = "$russian";
"$format" = "$russian_format";
"NSAppleEventsUsageDescription" = "$russian просит Pages преобразовать копию файла, чтобы открыть её.";
"NSFileProviderDomainUsageDescription" = "$russian показывает ваши документы в iCloud Drive и сохраняет правки в тех, которые вы открыли.";
STRINGS
    plutil -lint -s "$app/Contents/Resources/"*.lproj/InfoPlist.strings
    # shellcheck disable=SC2086 -- в $sign несколько аргументов
    codesign --force $sign "$app"
    echo "$app $version"
}

bundle Leko leko "Spreadsheet" org.openxmlformats.spreadsheetml.sheet Леко "Таблица" "public.comma-separated-values-text com.apple.iwork.numbers.sffnumbers com.microsoft.excel.xls org.oasis-open.opendocument.spreadsheet"
bundle Nimi nimi "Word Document" org.openxmlformats.wordprocessingml.document Ними "Документ Word" "com.microsoft.word.doc public.rtf org.oasis-open.opendocument.text"
bundle Pona pona "Markdown Document" net.daringfireball.markdown Пона "Документ Markdown" public.plain-text

[ -n "$install" ] || exit 0

# Закрывает приложение, как это сделал бы человек: оно успевает сохранить правки.
close() {
    exe="/$1.app/Contents/MacOS/$1\$"
    pgrep -f "$exe" >/dev/null || return 0
    osascript -e "tell application id \"app.$2.$1\" to quit"
    for _ in $(seq 1 60); do
        pgrep -f "$exe" >/dev/null || return 0
        sleep 0.25
    done
    echo "$1 не закрывается, установка остановлена." >&2
    return 1
}

place() {
    close "$1" "$2"
    # Имя папки остаётся прежним и по дороге: на `X.app.new` Dock открывает её как обычную папку.
    new=$(mktemp -d "/Applications/.tomo-lipu.XXXXXX")
    mkdir "$new/old"
    ditto "dist/$1.app" "$new/$1.app"
    codesign --verify --deep --strict "$new/$1.app"
    [ ! -e "/Applications/$1.app" ] || mv "/Applications/$1.app" "$new/old/"
    mv "$new/$1.app" "/Applications/$1.app" || { mv "$new/old/$1.app" /Applications/; exit 1; }
    rm -rf "$new"
    ls=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
    # Второй копии рядом не остаётся: система могла бы запустить её.
    for copy in "$PWD/dist/$1.app" "$new/$1.app" "$new/old/$1.app"; do
        "$ls" -u "$copy" >/dev/null 2>&1 || true
    done
    rm -rf "dist/$1.app"
    "$ls" -f "/Applications/$1.app"
    echo "/Applications/$1.app $version"
}

place Leko leko
place Nimi nimi
place Pona pona
