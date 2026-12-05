import { describe, expect, test } from "bun:test";
import { ARTIFACT_CSP, buildArtifactSrcDoc } from "../src/components/artifact-document.ts";

describe("buildArtifactSrcDoc", () => {
  test("injects the CSP as the first element of an existing <head> without nesting documents", () => {
    const doc = buildArtifactSrcDoc({
      mimeType: "text/html",
      content: '<!DOCTYPE html><html lang="en"><head><title>Chart</title><script>run()</script></head><body></body></html>',
    });
    expect(doc).toStartWith('<!DOCTYPE html><html lang="en"><head><meta http-equiv="Content-Security-Policy"');
    expect(doc.match(/<html/gi)).toHaveLength(1);
    expect(doc.match(/<!doctype/gi)).toHaveLength(1);
    expect(doc.indexOf("Content-Security-Policy")).toBeLessThan(doc.indexOf("<script>"));
  });

  test("adds a head to head-less documents and wraps only fragments and SVGs", () => {
    const headless = buildArtifactSrcDoc({ mimeType: "text/html", content: "<html><body><p>x</p></body></html>" });
    expect(headless).toStartWith("<html><head><meta http-equiv=\"Content-Security-Policy\"");
    expect(headless.match(/<html/gi)).toHaveLength(1);

    const fragment = buildArtifactSrcDoc({ mimeType: "text/html", content: "<div id=app></div><script>1</script>" });
    expect(fragment).toMatch(/^<!doctype html><html><head><meta http-equiv="Content-Security-Policy"[^>]*>.*<\/head><body><div id=app>/);

    const svg = buildArtifactSrcDoc({ mimeType: "image/svg+xml", content: '<?xml version="1.0"?><svg viewBox="0 0 1 1"></svg>' });
    expect(svg).toContain("<body><svg");
    expect(svg).not.toContain("<?xml");
  });

  test("puts the CSP before any markup that precedes <head> and omits navigate-to", () => {
    const doc = buildArtifactSrcDoc({
      mimeType: "text/html",
      content: "<!doctype html><script>early()</script><html><head></head></html>",
    });
    expect(doc.indexOf("Content-Security-Policy")).toBeLessThan(doc.indexOf("<script>"));
    expect(ARTIFACT_CSP).not.toContain("navigate-to");
    expect(ARTIFACT_CSP).toContain("connect-src 'none'");
  });
});
