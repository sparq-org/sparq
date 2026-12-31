/** The part of the Network Information API that this uses. Only some browsers have it. */
interface Connection {
  saveData?: boolean;
  effectiveType?: string;
}

/**
 * Does a large download that nobody asked for cost this visitor too much? True when their browser
 * is set to save data, or when the line is as slow as 2G. False where the browser doesn't tell.
 */
export function savesData(): boolean {
  const connection = (navigator as Navigator & { connection?: Connection }).connection;
  return connection?.saveData === true || /2g$/.test(connection?.effectiveType ?? "");
}
