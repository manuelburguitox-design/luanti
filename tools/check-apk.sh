#!/usr/bin/env bash
# Gate 1 — checklist automático de empaquetado de un APK.
#
# Verifica las propiedades de empaquetado que causaron crashes reales en el
# dispositivo del propietario (LAVA LZX407, Android 12) y las que un APK
# "saludable" debe tener:
#
#   1. ABI: qué lib/<abi>/ hay (el dispositivo del propietario es arm64-v8a).
#   2. Método de compresión de los .so: Deflated (se extraen alineados al
#      instalar) o Stored (Android los mmap-ea DIRECTO desde el zip y exige
#      alineación de página — el crash de 2026-12-18 fue un .so Stored
#      misalineado: UnsatisfiedLinkError antes de android_main).
#   3. Alineación: `zipalign -c -v -p 4` (4 bytes general + páginas 4096 para
#      .so sin comprimir).
#   4. Firma: esquemas v1/v2/v3 detectados por apksigner (Android 7+ exige v2).
#   5. Manifest: package, minSdk, targetSdk, permisos, native-code,
#      launchable-activity (aapt2 dump badging).
#   6. ELF de cada .so: máquina (AArch64), tipo (DYN/PIE) y DT_NEEDED
#      (readelf del NDK) — un .so corrupto o de la ABI equivocada falla aquí.
#
# Con un segundo argumento (APK de referencia, p. ej. el oficial de Luanti
# descargado de sus GitHub releases) compara los atributos clave y marca las
# diferencias RIESGOSAS (método Stored, esquemas de firma, ABI).
#
# Uso:
#   tools/check-apk.sh <apk> [referencia.apk]
#
# Entorno: ANDROID_HOME (o ANDROID_SDK_ROOT) apuntando al SDK; el readelf se
# busca bajo $ANDROID_HOME/ndk/<ver>/toolchains/llvm/prebuilt/linux-x86_64/bin.
#
# Sale 0 si todos los checks PASS; 1 si algún check falla.
set -u

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
    echo "uso: $0 <apk> [referencia.apk]" >&2
    exit 2
fi

APK="$1"
REF="${2:-}"

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ] || [ ! -d "$SDK" ]; then
    echo "ERROR: define ANDROID_HOME (SDK Android no encontrado)" >&2
    exit 2
fi

# --- localización de herramientas ---
BUILD_TOOLS=$(ls -d "$SDK"/build-tools/* 2>/dev/null | sort -V | tail -1)
if [ -z "$BUILD_TOOLS" ]; then
    echo "ERROR: sin build-tools en $SDK" >&2
    exit 2
fi
AAPT2="$BUILD_TOOLS/aapt2"
APKSIGNER="$BUILD_TOOLS/apksigner"
ZIPALIGN="$BUILD_TOOLS/zipalign"
NDK_BIN=$(ls -d "$SDK"/ndk/*/toolchains/llvm/prebuilt/linux-x86_64/bin 2>/dev/null | sort -V | tail -1)
READELF="${NDK_BIN:+$NDK_BIN/llvm-readelf}"

FAILURES=0
pass() { echo "  PASS  $1"; }
fail() { echo "  FAIL  $1"; FAILURES=$((FAILURES + 1)); }
warn() { echo "  WARN  $1"; }
info() { echo "  ....  $1"; }

# Atributos clave de un APK para la comparación (uno "clave=valor" por línea).
apk_attrs() {
    local apk="$1"
    echo "abi=$(unzip -l "$apk" 2>/dev/null | grep -oE 'lib/[^/]+/' | sort -u | sed 's|lib/||; s|/||' | tr '\n' ',' | sed 's/,$//')"
    echo "so_method=$(unzip -v "$apk" 2>/dev/null | awk '$8 ~ /^lib\/.*\.so$/ {print $2}' | sort -u | tr '\n' ',' | sed 's/,$//')"
    echo "minSdk=$("$AAPT2" dump badging "$apk" 2>/dev/null | grep -oE "minSdkVersion:'[0-9]+'" | grep -oE '[0-9]+' | head -1)"
    echo "targetSdk=$("$AAPT2" dump badging "$apk" 2>/dev/null | grep -oE "targetSdkVersion:'[0-9]+'" | grep -oE '[0-9]+' | head -1)"
    echo "package=$("$AAPT2" dump badging "$apk" 2>/dev/null | grep -oE "^package: name='[^']+'" | head -1 | sed "s/package: name='//; s/'//")"
    echo "schemes=$("$APKSIGNER" verify -v "$apk" 2>/dev/null | grep -oE "Verified using v[0-9] scheme" | grep -oE 'v[0-9]' | sort -u | tr '\n' ',' | sed 's/,$//')"
}

check_apk() {
    local apk="$1" label="$2"
    echo "== Checklist de empaquetado: $label ($apk) =="
    if [ ! -f "$apk" ]; then
        fail "el archivo no existe"
        return
    fi
    info "tamaño: $(du -h "$apk" | cut -f1)  md5: $(md5sum "$apk" | cut -d' ' -f1)"

    # 1. ABI
    local abis
    abis=$(unzip -l "$apk" 2>/dev/null | grep -oE 'lib/[^/]+/' | sort -u | sed 's|lib/||; s|/||' | tr '\n' ' ')
    if [ -z "$abis" ]; then
        fail "el APK no trae librerías nativas (lib/<abi>/)"
    else
        pass "ABIs: $abis"
        case " $abis " in
            *" arm64-v8a "*) pass "incluye arm64-v8a (el dispositivo del propietario)" ;;
            *) warn "NO incluye arm64-v8a (el LAVA LZX407 es arm64)" ;;
        esac
    fi

    # 2. Método de compresión de los .so
    local stored deflated
    stored=$(unzip -v "$apk" 2>/dev/null | awk '$8 ~ /^lib\/.*\.so$/ && $2 == "Stored" {print $8}')
    deflated=$(unzip -v "$apk" 2>/dev/null | awk '$8 ~ /^lib\/.*\.so$/ && $2 ~ /^Defl/ {print $8}')
    if [ -n "$stored" ]; then
        info ".so Stored (sin comprimir): $(echo "$stored" | tr '\n' ' ')"
        info "  → Android los mmap-ea directo: exigen alineación de página (check 3)"
    fi
    if [ -n "$deflated" ]; then
        pass ".so Deflated (se extraen alineados al instalar): $(echo "$deflated" | tr '\n' ' ')"
    fi
    if [ -z "$stored" ] && [ -z "$deflated" ]; then
        fail "no se encontraron .so bajo lib/ (¿build sin nativos?)"
    fi

    # 3. Alineación (zipalign check: 4 bytes general + páginas para .so Stored)
    if "$ZIPALIGN" -c -v -p 4 "$apk" > /tmp/zipalign-check.out 2>&1; then
        pass "zipalign -c -v -p 4 (4 bytes + páginas .so)"
    else
        fail "zipalign -c -v -p 4:"
        grep -E "Verification error|FAIL" /tmp/zipalign-check.out | head -5 | sed 's/^/        /'
    fi

    # 4. Firma
    local sig schemes
    sig=$("$APKSIGNER" verify -v "$apk" 2>&1)
    if echo "$sig" | grep -q "DOES NOT"; then
        fail "apksigner: $(echo "$sig" | head -1)"
        echo "$sig" | head -5 | sed 's/^/        /'
    else
        schemes=$(echo "$sig" | grep -oE "Verified using v[0-9] scheme" | grep -oE 'v[0-9]' | sort -u | tr '\n' ',' | sed 's/,$//')
        pass "firma verificada (esquemas: ${schemes:-?})"
        case "$schemes" in
            *2*) pass "esquema v2 presente (Android 7+: instalable)" ;;
            *) fail "sin esquema v2 (Android 7+ rechaza APKs solo-v1)" ;;
        esac
    fi

    # 5. Manifest
    local badging
    badging=$("$AAPT2" dump badging "$apk" 2>&1)
    if [ -z "$badging" ] || echo "$badging" | grep -q "^ERROR"; then
        fail "aapt2 dump badging falló"
    else
        pass "package: $(echo "$badging" | grep -oE "^package: name='[^']+'" | head -1)"
        pass "minSdk: $(echo "$badging" | grep -oE "minSdkVersion:'[0-9]+'" | head -1)"
        pass "targetSdk: $(echo "$badging" | grep -oE "targetSdkVersion:'[0-9]+'" | head -1)"
        pass "launchable: $(echo "$badging" | grep -oE "launchable-activity: name='[^']+'" | head -1)"
        echo "$badging" | grep -E "^uses-permission" | sed 's/^/        /'
        if echo "$badging" | grep -q "native-code"; then
            pass "native-code declarado: $(echo "$badging" | grep -oE "native-code: '[^']+'" | head -1)"
        else
            warn "manifest sin native-code (informativo)"
        fi
        if "$AAPT2" dump xmltree "$apk" AndroidManifest.xml 2>/dev/null | grep -q "extractNativeLibs"; then
            info "manifest declara extractNativeLibs explícito (revisar)"
        fi
    fi

    # 6. ELF de los .so
    if [ -n "$READELF" ]; then
        local tmpdir so machine type needed
        tmpdir=$(mktemp -d)
        # shellcheck disable=SC2064
        trap "rm -rf '$tmpdir'" RETURN
        unzip -o -q "$apk" "lib/*/*.so" -d "$tmpdir" 2>/dev/null
        for so in $(find "$tmpdir/lib" -name "*.so" 2>/dev/null | sort); do
            machine=$("$READELF" -h "$so" 2>/dev/null | grep -E "Machine:" | sed 's/.*Machine: *//')
            type=$("$READELF" -h "$so" 2>/dev/null | grep -E "Type:" | sed 's/.*Type: *//')
            case "$machine" in
                *AArch64*|*ARM*) pass "$(basename "$so"): ELF $machine ($type)" ;;
                *) fail "$(basename "$so"): máquina ELF inesperada: $machine" ;;
            esac
            needed=$("$READELF" -d "$so" 2>/dev/null | grep "NEEDED" | sed 's/.*Shared library: *//' | tr '\n' ' ')
            info "$(basename "$so") DT_NEEDED: ${needed:-(ninguno)}"
        done
    else
        warn "readelf del NDK no encontrado: check ELF saltado"
    fi
    echo
}

check_apk "$APK" "nuestro"

# Comparación con la referencia (opcional).
if [ -n "$REF" ]; then
    check_apk "$REF" "referencia"
    echo "== Comparación nuestro vs referencia =="
    paste <(apk_attrs "$APK") <(apk_attrs "$REF") | while IFS=$'\t' read -r ours theirs; do
        key="${ours%%=*}"; oval="${ours#*=}"; tval="${theirs#*=}"
        if [ "$oval" = "$tval" ]; then
            echo "  same  $key: $oval"
        else
            echo "  DIFF  $key: nuestro=$oval  referencia=$tval"
        fi
    done
    # Riesgos concretos de la comparación.
    our_stored=$(unzip -v "$APK" 2>/dev/null | awk '$8 ~ /^lib\/.*\.so$/ && $2 == "Stored"' | wc -l)
    ref_stored=$(unzip -v "$REF" 2>/dev/null | awk '$8 ~ /^lib\/.*\.so$/ && $2 == "Stored"' | wc -l)
    if [ "$our_stored" -gt 0 ] && [ "$ref_stored" -eq 0 ]; then
        warn "RIESGO: nuestros .so son Stored y la referencia los lleva Deflated"
        warn "        (el crash 2026-12-18 fue exactamente un .so Stored misalineado)"
    fi
    if ! "$APKSIGNER" verify -v "$APK" 2>&1 | grep -q "v2"; then
        fail "RIESGO: sin firma v2 (la referencia sí la tiene)"
    fi
    echo
fi

if [ "$FAILURES" -gt 0 ]; then
    echo "RESULTADO: $FAILURES check(s) FALLIDO"
    exit 1
fi
echo "RESULTADO: todos los checks PASS"