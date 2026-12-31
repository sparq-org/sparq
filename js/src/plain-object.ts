/**
 * The own values of `value`, a plain object of this realm (prototype `Object.prototype` or
 * `null`) whose own properties are all enumerable string-keyed data properties, named in
 * `allowed` where that is given; anything else is a TypeError. The values are taken from the
 * property descriptors, so no getter runs and nothing inherited is consulted. `caller` and
 * `what` name the function and its argument in the message.
 * @internal
 */
export function plainObject(
  caller: string,
  value: unknown,
  what: string,
  allowed?: readonly string[],
): Record<string, unknown> {
  const proto = typeof value === 'object' && value !== null ? Object.getPrototypeOf(value) : undefined;
  if (proto !== Object.prototype && proto !== null) {
    throw new TypeError(`${caller}: ${what} must be a plain object`);
  }
  const values: Record<string, unknown> = Object.create(null);
  for (const key of Reflect.ownKeys(value as object)) {
    const d = Object.getOwnPropertyDescriptor(value, key);
    if (typeof key !== 'string' || (allowed && !allowed.includes(key))) {
      const expected = allowed ? ` (expected ${allowed.join(', ')})` : '';
      throw new TypeError(`${caller}: unknown ${what} key ${String(key)}${expected}`);
    }
    if (!d || !d.enumerable || !('value' in d)) {
      throw new TypeError(`${caller}: ${what}.${key} must be a plain enumerable value`);
    }
    values[key] = d.value;
  }
  return values;
}
