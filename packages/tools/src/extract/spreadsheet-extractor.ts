import ExcelJS from "exceljs";

/** Extract a bounded, clearly labeled preview; formulas are not recalculated. */
export async function extractSpreadsheetText(bytes: Uint8Array): Promise<string> {
  const workbook = new ExcelJS.Workbook();
  await workbook.xlsx.load(Buffer.from(bytes) as never);
  const lines: string[] = [];
  let remaining = 24_000;
  let truncated = false;
  for (const sheet of workbook.worksheets) {
    const heading = `Sheet: ${sheet.name} (${sheet.rowCount} rows)`;
    if (remaining < heading.length + 1) { truncated = true; break; }
    lines.push(heading);
    remaining -= heading.length + 1;
    const maxRow = Math.min(sheet.rowCount, 100);
    if (sheet.rowCount > maxRow) truncated = true;
    for (let rowNumber = 1; rowNumber <= maxRow; rowNumber++) {
      const row = sheet.getRow(rowNumber);
      const cells: string[] = [];
      const maxColumn = Math.min(row.cellCount, 50);
      if (row.cellCount > maxColumn) truncated = true;
      for (let column = 1; column <= maxColumn; column++) {
        const cell = row.getCell(column);
        const value = cell.value;
        let text = cell.text;
        if (value && typeof value === "object" && "formula" in value) {
          text = `formula: ${value.formula}; cached result: ${value.result ?? "unavailable"}`;
        }
        const normalized = text.replace(/[\r\n\t]+/g, " ");
        if (normalized.length > 500) truncated = true;
        cells.push(normalized.slice(0, 500));
      }
      const line = `${rowNumber}\t${cells.join("\t")}`;
      if (line.length + 1 > remaining) { truncated = true; break; }
      lines.push(line);
      remaining -= line.length + 1;
    }
    if (remaining <= 0) break;
  }
  if (truncated) lines.push("[Preview truncated; not all workbook data is shown.]");
  return lines.join("\n") || "Workbook contains no worksheets.";
}
