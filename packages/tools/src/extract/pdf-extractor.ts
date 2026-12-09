import { extractText } from "unpdf";

export interface ExtractedPdfText {
  text: string;
  pages: string[];
  pageCount: number;
}

/**
 * Extracts text and per-page strings from raw PDF bytes using unpdf (serverless PDF.js).
 * Copies input bytes so PDF.js cannot detach the caller's underlying ArrayBuffer.
 */
export async function extractPdfText(
  bytes: Uint8Array,
): Promise<ExtractedPdfText> {
  if (bytes.byteLength === 0) {
    throw new Error("PDF buffer is empty");
  }
  const copy = new Uint8Array(bytes);
  const result = await extractText(copy, { mergePages: false });
  const pages = (Array.isArray(result.text) ? result.text : [result.text]).map(
    (page) => page.trim(),
  );
  const pageCount = result.totalPages;
  const text =
    pages.length <= 1
      ? (pages[0] ?? "")
      : pages
          .map((page, index) => (page.length > 0 ? `[Page ${index + 1}]\n${page}` : ""))
          .filter(Boolean)
          .join("\n\n");

  return {
    text,
    pages,
    pageCount,
  };
}
