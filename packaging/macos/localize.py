"""Localize the OS permission messages before the app is signed."""

from pathlib import Path
import plistlib
import sys

# Separate from in-app dialogs: macOS presents these in its own language.
messages = {
    "en": (
        "PinPaste captures screenshots and samples screen colors.",
        "PinPaste detects controls inside windows so you can select them precisely.",
    ),
    "zh-Hans": (
        "PinPaste 需要录屏权限才能截图和取色。",
        "PinPaste 使用辅助功能权限识别窗口中的控件，方便你精确框选。",
    ),
    "zh-Hant": (
        "PinPaste 需要螢幕錄製權限才能截圖和取色。",
        "PinPaste 使用輔助使用權限辨識視窗中的控制項，方便你精確選取。",
    ),
    "ja": (
        "PinPaste はスクリーンショットの撮影と画面上の色の取得に画面収録を使用します。",
        "ウインドウ内のボタンなどを検出して正確に選択するために、アクセシビリティを使用します。",
    ),
    "ko": (
        "PinPaste에서 화면을 캡처하고 색상을 추출하려면 화면 기록 권한이 필요합니다.",
        "창 안의 버튼 등을 감지하여 정확하게 선택하려면 손쉬운 사용 권한이 필요합니다.",
    ),
    "de": (
        "PinPaste benötigt die Bildschirmaufnahme für Screenshots und die Farbauswahl.",
        "PinPaste erkennt mit den Bedienungshilfen Steuerelemente in Fenstern zur präzisen Auswahl.",
    ),
    "es": (
        "PinPaste necesita grabar la pantalla para hacer capturas y seleccionar colores.",
        "PinPaste usa las funciones de accesibilidad para detectar y seleccionar controles en las ventanas.",
    ),
    "fr": (
        "PinPaste utilise l’enregistrement de l’écran pour effectuer des captures et prélever des couleurs.",
        "PinPaste utilise les fonctions d’accessibilité pour détecter et sélectionner les commandes des fenêtres.",
    ),
    "it": (
        "PinPaste usa la registrazione dello schermo per acquisire schermate e campionare colori.",
        "PinPaste usa le funzioni di accessibilità per rilevare e selezionare i controlli nelle finestre.",
    ),
    "pt-BR": (
        "O PinPaste usa a gravação da tela para fazer capturas e selecionar cores.",
        "O PinPaste usa os recursos de acessibilidade para detectar e selecionar controles nas janelas.",
    ),
    "ru": (
        "PinPaste использует запись экрана для создания снимков и выбора цвета.",
        "Универсальный доступ позволяет точно выделять элементы управления в окнах.",
    ),
}


def localize(contents):
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    if set(info["CFBundleLocalizations"]) != messages.keys():
        raise ValueError("Permission translations and CFBundleLocalizations differ")
    for tag, (screen, access) in messages.items():
        values = {"NSScreenCaptureUsageDescription": screen}
        if "NSAccessibilityUsageDescription" in info:
            values["NSAccessibilityUsageDescription"] = access
        folder = contents / "Resources" / f"{tag}.lproj"
        folder.mkdir(exist_ok=True)
        (folder / "InfoPlist.strings").write_bytes(
            plistlib.dumps(values, fmt=plistlib.FMT_BINARY)
        )


if __name__ == "__main__":
    localize(Path(sys.argv[1]))
