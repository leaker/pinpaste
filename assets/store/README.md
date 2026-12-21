# PinPaste store media

All four scenes use a fictional rail pass drawn for this project. The source images
were captured from PinPaste windows on macOS at 1x with the GPUI annotation tools,
image pin, rich HTML pin and color swatch. No customer data is used.

- 01 highlights the platform with a box and arrow.
- 02 shows two mosaic regions over sample passenger data. Pixelation does not guarantee anonymity.
- 03 labels departure, platform and seat in sequence.
- 04 keeps a ticket, a rich text itinerary and a color swatch visible together.

Run from the project root on macOS with Swift and ImageMagick installed.

```sh
packaging/store/screenshots.sh assets/store/source assets/store/mac mac
packaging/store/screenshots.sh assets/store/source assets/store/windows-preview windows
```

The Mac set contains 2560 × 1600 RGB PNGs for English and Simplified Chinese.
The 1920 × 1080 Windows set previews the layout using macOS captures. Before
submission, repeat the scenes on Windows and pass the new 1290 × 850 input
directory to the second command. Check that shortcut hints match the platform.
