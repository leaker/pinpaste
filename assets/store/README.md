# PinPaste store media

All four scenes use a fictional rail pass drawn for this project. The source images
come from PinPaste's own windows on macOS at 1x. Scenes 1 to 3 are the snip window with
its annotation tools, drawn off screen. Scene 4 was captured with an image pin, a rich
HTML pin and a color swatch. No customer data is used.

- 01 highlights the platform with a box and arrow.
- 02 shows two mosaic regions over sample passenger data. Their colors come from the
  white card around them, so the covered text is not in the picture.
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
