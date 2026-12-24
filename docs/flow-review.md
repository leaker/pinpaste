# Flow review

What using PinPaste showed beyond the code: how it compares, whether its limits make sense, what
the owner decided, and what is still open. Problems that were fixed are in the commit messages.
`just play` uses the app from a script without opening a window, which is handy for a review.

**Last review:** 2026-12-25, commits `a3077fc` to `b6feaac`, mosaic and blur only. That is
drawing them on a snip and on a pin, the setting for the former look, the keys `7` and `9`, and
what the README, the website and the store texts say about them. In the end, someone new to it
used it for ten minutes, once. That added points 3 and 5 to the open ones.

**Not reviewed yet:** everything else.

## Compared with others

From the official pages on 2026-12-25. “Not stated” means that the pages read do not say.

| | PinPaste | [PixPin][1] | [CleanShot X][2] | [Shottr][3] | [Flameshot][4] | Conclusion |
| --- | --- | --- | --- | --- | --- | --- |
| Effects | Mosaic, blur | Mosaic, blur, solid fill | Pixelate, blur, black out | Pixelate, blur, remove objects | Pixelate, which blurs at size 1 | Solid fill is open, see below |
| Can covered text be recovered? | Not by default. It is never read, and tests check that | Not stated | Pixelate is randomized “to prevent depixelization” | Small areas are scrambled “for better protection” | Blur “is not a good privacy protector”. Advises a filled rectangle | Keep |
| Brush or rectangle | Both, brush first | Both, pencil first | Not stated | Not stated | Not stated | Keep, as decided |
| Strength | Slider | Slider | Adjustable | Not stated | Adjustable | Keep |
| Keys | `7` mosaic, `9` blur | `Shift+7`, `Shift+[` by recognition | Not stated | `B` blurs a selection | Not stated | Keep |
| On pins | Yes | Yes | Not stated | Not stated | Not stated | Keep |
| Finds private details by itself | No | Phone numbers, e-mail addresses, IP addresses, URLs, nicknames, avatars | Not stated | Not stated | Not stated | Add, see below |

[1]: https://pixpin.com/docs/mark/mosaic
[2]: https://cleanshot.com/changelog
[3]: https://shottr.cc/newversion.html
[4]: https://flameshot.org/docs/advanced/protecting-your-privacy/

The [recognition of PixPin](https://pixpin.com/docs/annotation/auto-mosaic) has its own page. The
documentation of Snipaste could not be reached. For WeChat and Lark, no official page on this was
found.

## Numbers

The pages above give no ranges. Whatever the values, one more frame of a long stroke takes 0.05 to
0.14 ms on a 4K screen (Apple M4 Pro), so speed is no reason for a limit.

| Number | Range, default | What it is for | Conclusion |
| --- | --- | --- | --- |
| Width of the brush | 6 to 64, 26 | One line of text. The rectangle is quicker for more | Keep |
| Size of the mosaic cells | 3 to 24, 6 | Looks only. Every size hides the same | Keep |
| Strength of the blur | 1 to 24, 4 | Looks only. Every strength hides the same | Keep |
| Reach of the edges of a selection | 8 points outwards. Inwards 8, or 4 with a drawing tool, and at most a quarter of the side | The edge is easy to grab, and a selection around one line of text has room to draw | Changed in this review |

## When it is not enough

| Someone wants | They can |
| --- | --- |
| Colors like those of the original, as decoration | Turn on “Use the colors under mosaic & blur” in the settings |
| A solid block | Draw a rectangle, choose the filled one, choose black |
| To cover more than the widest brush does | Switch to the rectangle. It stays chosen |
| Another width or cell size on a pin | Change it while taking a snip. Pins use the last one |
| To cover what is below a toolbar | Begin next to it and drag on below it |
| To annotate a pin less than about 100 points high | Zoom in first. The toolbar covers it otherwise |
| To protect what was shared from version 1.0.5 or earlier | Change those passwords and keys. A picture that is out cannot be fixed |

## Decided by the owner

On 2026-12-25, to the plan that lists the first four points: “Go ahead with this plan, and leave
out *erase* for now.”

- Mosaic and blur never read what they cover. A covered face or photo turns into the colors around it.
- One setting brings the former look back. It is off by default and says that text can be recovered.
- Tools, sliders and the way they are used stay as they are. The brush remains the first choice.
- The README, the website and the store texts say the same as the product.
- No third effect that erases an area.

## Open

The ones that most people would miss come first.

1. **Find private details and offer to cover them all.** macOS already has text recognition.
   Windows and Linux need an engine first.
2. **Move the toolbar of a pin out of the picture,** and add the width and the cell size. It hides
   the lowest part of every pin that is annotated.
3. **Let the toolbar of a snip be moved.** With no room above or below the selection, it lies on
   top of it. Something private down there is easy to miss before sharing.
4. **A solid block in one step,** on pins as well. Their colors do not include black.
5. **Keep the options in place.** Their bar is centered, so choosing the filled rectangle moves the
   colors, and a click at the same place picks another one.

Outside of this review, testers missed scrolling capture and a way back to a snip that was closed.
