// What every replay store must do. The browser test runs it over IndexedDB.
const value = (byte) => new Uint8Array(32).fill(byte);

/** @param open `openReplayStore` @param name gives a fresh name @param equal throws on a difference */
export async function rules(open, name, equal) {
  let second = 100;
  const clock = () => second;
  const file = name();
  const store = await open(file, { clock });
  const accept = (challenge, from, until, pseudonym) =>
    store.accept({
      challenge: value(challenge),
      from,
      until,
      ...(pseudonym && { pseudonym: value(pseudonym) }),
    });

  // The window includes both ends, and a refused time records nothing.
  equal(await accept(1, 101, 110), 'window');
  equal(await accept(1, 90, 99), 'window');
  equal(await accept(1, 100, 110), 'accepted');
  equal(await accept(1, 100, 110), 'replay');
  equal(await accept(2, 90, 100), 'accepted');

  // A pseudonym is used once over all requests, and its refusal does not use up the challenge.
  equal(await accept(3, 90, 200, 50), 'accepted');
  equal(await accept(4, 90, 200, 50), 'replay');
  equal(await accept(4, 90, 200, 51), 'accepted');
  equal(await accept(4, 90, 200, 52), 'replay');
  equal(await accept(5, 90, 200, 52), 'accepted');

  // Two uses at once: one of them is refused.
  const both = await Promise.all([accept(6, 90, 200), accept(6, 90, 200)]);
  equal(both.sort().join(), 'accepted,replay');

  // Another opening of the same name knows everything.
  const other = await open(file, { clock });
  equal(await other.accept({ challenge: value(1), from: 90, until: 110 }), 'replay');
  other.close();

  // Used challenges are forgotten after their window. A clock that goes back brings none of them
  // back, and requests that end later still work.
  second = 111;
  equal(await accept(7, 90, 300), 'accepted');
  second = 105;
  equal(await accept(1, 100, 110), 'window');
  equal(await accept(2, 90, 109), 'window');
  equal(await accept(8, 100, 111), 'accepted');
  equal(await accept(3, 90, 200), 'replay');
  // The same after a clock that was far ahead for a moment. Pseudonyms stay.
  second = 1e9;
  equal(await accept(9, 0, 2e9), 'accepted');
  second = 120;
  equal(await accept(3, 90, 200), 'window');
  equal(await accept(10, 90, 300, 50), 'window');
  equal(await accept(10, 90, 301, 50), 'replay');
  equal(await accept(10, 90, 301), 'accepted');
  store.close();
}
