import { describe, expect, test } from "bun:test";
import { ARTIFACT_CSP, buildArtifactSrcDoc } from "../src/components/artifact-document.ts";
import { chartSpecToCsv, parseChartArtifact } from "../src/components/ChartArtifactView.tsx";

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

  test("parses valid chart artifacts, normalizes columns/series, exports CSV, and falls back gracefully on invalid JSON", () => {
    const valid = parseChartArtifact(
      JSON.stringify({
        type: "bar",
        title: "Quarterly Spend",
        xLabel: "Quarter",
        yLabel: "USD",
        columns: ["quarter", { key: "compute", label: "Compute" }, "storage"],
        data: [
          { quarter: "Q1", compute: 1200, storage: 300 },
          { quarter: "Q2", compute: 1450, storage: 340 },
        ],
      }),
    );
    expect(valid.ok).toBe(true);
    if (valid.ok) {
      expect(valid.spec.type).toBe("bar");
      expect(valid.spec.xKey).toBe("quarter");
      expect(valid.spec.series.map((s) => s.key)).toEqual(["compute", "storage"]);
      const csv = chartSpecToCsv(valid.spec);
      expect(csv).toBe("quarter,Compute,storage\nQ1,1200,300\nQ2,1450,340");
    }

    const malformed = parseChartArtifact("{not valid json");
    expect(malformed.ok).toBe(false);
    if (!malformed.ok) {
      expect(malformed.formattedSource).toBe("{not valid json");
    }

    const emptyRows = parseChartArtifact(JSON.stringify({ type: "line", data: [] }));
    expect(emptyRows.ok).toBe(false);
  });
});
