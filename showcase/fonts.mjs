// SPDX-License-Identifier: MIT
// Always put the general fallback first. The fixed local set is independent
// of document contents and is loaded before either preview or race timing.
const faces = [
  ...["Regular", "Bold", "Italic", "BoldItalic"].map(style => "LiberationSans-" + style + ".ttf"),
  ...["Serif", "Fixed"].flatMap(family =>
    ["", "Bold", "Italic", "BoldItalic"].map(style => "Foxit" + family + style + ".pfb")),
  "FoxitSymbol.pfb", "FoxitDingbats.pfb",
];

export function standardFonts() {
  return Promise.all(faces.map(async name => {
    const url = new URL("./pdfjs/standard_fonts/" + name, import.meta.url);
    const response = await fetch(url);
    if (!response.ok) throw new Error("Bundled fallback font unavailable (" + name + ")");
    return response.arrayBuffer();
  }));
}
