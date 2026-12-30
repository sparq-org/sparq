//! One pass over the spelling of a date, a dateTime or a number. The automaton
//! extends the one for numbers, because the year of a date starts like a number.
//! So a text that can be either needs one walk. The digits of the year are the
//! mantissa of a number. The other digits of a date take the place of an
//! exponent: they make one long number, of which the fields are the digits.
use crate::expr_arith::small_word;
use crate::suite_constants::{CLASS_DATE, CLASS_DATE_TIME, CLASS_LOCAL_DATE_TIME, CLASS_NONE, CLASS_UNREPRESENTABLE};
use crate::term_key::class_key;
use crate::term_number::{
    ACCEPTS, BARE_POINT, capped, CLASS, CLASSES, COUNTS, DEAD, decimal_digits, DIGIT, DONE, END, ending_at,
    EXPONENT_MARKER, FIELD_DIGITS, LANE, lanes, MARKER, MINUS, NEXT, Number, PLUS, POINT, POINT_DIGIT, POINT_ZERO,
    positional, power_of_ten, POWERS, START, STATES, Walk, walk, WEIGHTS, WHOLE, WHOLE_ZERO, ZERO, ZULU,
};
use std::collections::bounded_vec::BoundedVec;

// The states after those of a number, named after the byte that was read last.
// Only a text without a plus sign can become a date.
global NEGATIVE: u32 = 15;
// One to four zeros. Two to four digits of which only the first ones are zeros.
// One to three digits of which the first is no zero, and four or more of them.
// Only such a year has more than four digits.
global ZEROS: u32 = 16;
global LED: u32 = 20;
global YEAR: u32 = 23;
// The end of a date.
global ENDED: u32 = 27;
// The minus sign behind the year, then "MM-DDThh:mm:ss" byte by byte.
global DASH: u32 = 28;
global DAY: u32 = 33;
global CLOCK: u32 = 34;
global SECOND: u32 = 42;
// The point of the seconds, and a place behind it that is zero or not.
global DOT: u32 = 43;
global PLACE_ZERO: u32 = 44;
global PLACE: u32 = 45;
// The time zone: "Z", or a sign and "hh:mm" byte by byte.
global UTC: u32 = 46;
global AHEAD: u32 = 47;
global BEHIND: u32 = 48;
global OFFSET: u32 = 53;
global ALL: u32 = 54;

global NEXT_ALL: [u8; ALL * CLASSES] = transitions();
global COUNTS_ALL: [Field; ALL] = counts();
global WEIGHTS_ALL: [Field; ALL] = weights();
global POWERS_ALL: [Field; ALL] = powers();
// One after a number and two after a date.
global VERDICTS: [u8; ALL] = verdicts();
global IS_PLACE: [bool; ALL] = {
    let mut out = [false; ALL];
    out[PLACE] = true;
    out
};

type Transitions = [u8; ALL * CLASSES];

fn transitions() -> Transitions {
    let mut out = [DEAD; ALL * CLASSES];
    for i in 0..STATES * CLASSES { out[i] = NEXT[i]; }
    let edges: [(u32, u32, u32); 24] = [
        (START as u32, ZERO, ZEROS), (START as u32, DIGIT, YEAR), (START as u32, MINUS, NEGATIVE),
        (NEGATIVE, ZERO, ZEROS), (NEGATIVE, DIGIT, YEAR), (NEGATIVE, POINT, BARE_POINT as u32),
        (ZEROS, ZERO, ZEROS + 1), (ZEROS + 1, ZERO, ZEROS + 2), (ZEROS + 2, ZERO, ZEROS + 3),
        (ZEROS + 3, ZERO, WHOLE_ZERO as u32),
        (ZEROS, DIGIT, LED), (ZEROS + 1, DIGIT, LED + 1), (ZEROS + 2, DIGIT, LED + 2), (ZEROS + 3, DIGIT, WHOLE as u32),
        (ZEROS + 3, MINUS, DASH), (LED + 2, MINUS, DASH), (YEAR + 3, MINUS, DASH),
        (SECOND, POINT, DOT), (DOT, ZERO, PLACE_ZERO), (DOT, DIGIT, PLACE),
        (PLACE_ZERO, ZERO, PLACE_ZERO), (PLACE_ZERO, DIGIT, PLACE), (PLACE, ZERO, PLACE_ZERO), (PLACE, DIGIT, PLACE),
    ];
    for edge in edges { out[edge.0 * CLASSES + edge.1] = edge.2 as u8; }
    for state in LED..YEAR + 4 {
        // The last state of each kind holds four digits.
        let next = if state == LED + 2 { WHOLE as u32 } else if state == YEAR + 3 { state } else { state + 1 };
        out[state * CLASSES + ZERO] = next as u8;
        out[state * CLASSES + DIGIT] = next as u8;
    }
    for state in ZEROS..YEAR + 4 {
        out[state * CLASSES + POINT] = if state < LED { POINT_ZERO } else { POINT_DIGIT };
        out[state * CLASSES + MARKER] = EXPONENT_MARKER;
        out[state * CLASSES + END] = DONE;
    }
    out = chain(out, DASH, DASH + 1, "##-##T##:##:##".as_bytes());
    for sign in [AHEAD, BEHIND] { out = chain(out, sign, BEHIND + 1, "##:##".as_bytes()); }
    for state in [DAY, SECOND, PLACE_ZERO, PLACE] {
        out[state * CLASSES + ZULU] = UTC as u8;
        out[state * CLASSES + PLUS] = AHEAD as u8;
        out[state * CLASSES + MINUS] = BEHIND as u8;
    }
    for state in [DAY, SECOND, PLACE_ZERO, PLACE, UTC, OFFSET, ENDED] { out[state * CLASSES + END] = ENDED as u8; }
    out
}

// One state for each byte of a layout, in which # is any digit.
fn chain<let N: u32>(mut out: Transitions, from: u32, first: u32, layout: [u8; N]) -> Transitions {
    for i in 0..N {
        let state = if i == 0 { from } else { first + i - 1 };
        for b in 48..58 {
            let class = if layout[i] != 35 { CLASS[layout[i] as u32] } else { CLASS[b] };
            out[state * CLASSES + class as u32] = (first + i) as u8;
        }
    }
    out
}

// Every state between the first and the last one whose byte is a digit.
fn is_field(state: u32) -> bool {
    let inside = |first: u32, last: u32| (state >= first) & (state <= last);
    (inside(DASH + 1, SECOND) & (state != DAY - 2) & (state != CLOCK) & (state != CLOCK + 3) & (state != CLOCK + 6))
        | inside(PLACE_ZERO, PLACE) | (inside(BEHIND + 1, OFFSET) & (state != OFFSET - 2))
}

// As for a number: bytes read, digits of the number or the year, places behind
// a point, and digits from the first that is not zero. Then one bit each for a
// point, an exponent and its minus sign, and for the time, "Z", "+" and "-".
fn counts() -> [Field; ALL] {
    let mut out = [1; ALL];
    for i in 0..STATES { out[i] = COUNTS[i]; }
    for i in ZEROS..YEAR + 4 { out[i] += LANE + if i < LED { 0 } else { LANE * LANE * LANE }; }
    for i in PLACE_ZERO..PLACE + 1 { out[i] += LANE * LANE; }
    let flags = LANE * LANE * LANE * LANE;
    let bits: [(u32, Field); 5] = [(DOT, 1), (CLOCK, 8), (UTC, 16), (AHEAD, 32), (BEHIND, 64)];
    for bit in bits { out[bit.0] += flags * bit.1; }
    out[ENDED] = 0;
    out
}

fn weights() -> [Field; ALL] {
    let mut out = [0; ALL];
    for i in 0..STATES { out[i] = WEIGHTS[i]; }
    for i in ZEROS..YEAR + 4 { out[i] = 1; }
    out
}

fn powers() -> [Field; ALL] {
    let mut out = [0; ALL];
    for i in 0..STATES { out[i] = POWERS[i]; }
    for i in DASH..ALL { out[i] = is_field(i) as Field; }
    out
}

fn verdicts() -> [u8; ALL] {
    let mut out = [0; ALL];
    for i in 0..STATES { out[i] = ACCEPTS[i] as u8; }
    for i in ZEROS..YEAR + 4 { out[i] = 1; }
    for state in [ENDED, DAY, SECOND, PLACE_ZERO, PLACE, UTC, OFFSET] { out[state] = 2; }
    out
}

/// What one walk tells about a text.
pub(crate) struct Scan<let L: u32> {
    text: BoundedVec<u8, L>,
    states: [u32; L],
    number: bool,
    date: bool,
    signed: bool,
    negative: bool,
    counts: [Field; 4],
    flags: [bool; 7],
    // The digits of a mantissa or a year, and all digits behind it. Both are
    // zero in a longer text, which does not fit in a field.
    mantissa: Field,
    rest: Field,
}

/// `text` has zero padding, as every opened or constructed string.
pub(crate) fn scan<let L: u32>(text: BoundedVec<u8, L>) -> Scan<L> {
    let Walk { states, total } = walk(text, NEXT_ALL, COUNTS_ALL);
    let (counts, flags) = lanes::<7>(total);
    // An interior zero byte leaves fewer bytes read than the text has.
    let whole = counts[0] == text.len() as Field;
    let verdict = if L == 0 { 0 } else { VERDICTS[states[L - 1]] };
    let number = whole & (verdict == 1);
    let date = whole & (verdict == 2);
    let first = crate::term_key::at(text, 0);
    let negative = first == 45;
    let signed = negative | (first == 43);
    let formed = number | date;
    let (mantissa, rest) = if L > FIELD_DIGITS { (0, 0) } else {
        (ending_at::<L>(positional(text, states, WEIGHTS_ALL), counts[1] + signed as Field, formed),
            ending_at::<L>(positional(text, states, POWERS_ALL), text.len() as Field, formed))
    };
    Scan { text, states, number, date, signed, negative, counts, flags, mantissa, rest }
}

pub(crate) fn calendar<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> Calendar {
    scan(text).calendar(date)
}

impl<let L: u32> Scan<L> {
    /// The number in the text. It equals the one of `term_number::read`.
    pub(crate) fn number(self) -> Number<L> {
        if L > FIELD_DIGITS { crate::term_number::read(self.text) } else {
            Number {
                valid: self.number, signed: self.signed, negative: self.negative,
                point: self.flags[0], exponent: self.flags[1], exponent_negative: self.flags[2],
                digits: self.counts[1], fraction: self.counts[2], significant: self.counts[3],
                power: capped::<L>(if self.number { self.rest } else { 0 }),
                mantissa: if self.number { self.mantissa } else { 0 },
                places: [0; L], is_digit: [false; L], pointed: [false; L],
            }
        }
    }
}

/// The same lexical validation feeds both the credential value key and
/// component access. A local dateTime can have an unrepresentable key.
pub(crate) struct Calendar {
    pub class: u8,
    pub key: Field,
    pub zoned: bool,
    // The time zone in minutes, and whether it lies behind UTC.
    pub behind: bool,
    pub minutes: u32,
    pub negative: bool,
    // The year and the Unix day. Both are zero for a year of over twelve digits.
    pub year: Field,
    pub day_number: Field,
    pub year_len: u32,
    pub month: u32,
    pub day: u32,
    pub month_days: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    // Where the places of the seconds start and the time zone starts.
    pub fraction: u32,
    pub zone: u32,
    // The first three places of the seconds, and whether the others are zero.
    pub millis: u32,
    pub precise: bool,
    // The places of the seconds, moved to the left end of the L - 20 places
    // that fit. Zero for a longer text.
    pub places: Field,
}

// The fields behind the year.
struct Fields {
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    zone_hour: u8,
    zone_minute: u8,
    // The places of the seconds: the first three, whether the others are zero,
    // and all of them as in `Calendar`.
    millis: Field,
    precise: bool,
    places: Field,
}

// How the text behind the year is laid out. All parts are empty without a date.
struct Layout {
    timed: bool,
    point: bool,
    places: Field,
    utc: bool,
    offset: bool,
}

unconstrained fn split_rest(rest: Field, layout: Layout) -> ([u8; 7], Field) {
    let digits = decimal_digits(rest);
    let two = |at: u32| digits[at] + 10 * digits[at + 1];
    let mut start = layout.utc as u32;
    let mut zone = [0; 2];
    if layout.offset { zone = [two(3), two(0)]; start = 6; }
    let places = layout.places as u32;
    let mut value: Field = 0;
    for i in 0..places { value = value * 10 + digits[start + places - 1 - i] as Field; }
    start += places + layout.point as u32;
    let mut out = [0, 0, 0, 0, 0, zone[0], zone[1]];
    if layout.timed { for i in 0..5 { out[4 - i] = two(start + 3 * i); } }
    else { out[0] = two(start + 3); out[1] = two(start); }
    (out, value)
}

unconstrained fn split_places(places: Field, unit: Field) -> (u16, Field) {
    let digits = decimal_digits(places);
    let mut width = 0;
    let mut rest = unit;
    for _ in 0..77 { if rest != 1 { rest = rest / 10; width += 1; } }
    let mut millis: Field = 0;
    for i in 0..3 { millis = millis * 10 + digits[width + 2 - i] as Field; }
    (millis as u16, places - millis * unit)
}

// The digits behind the year make one number, with a zero for every other byte:
// "MM-DDThh:mm:ss" and a zero for a point, then the places, then "hh:mm" of the
// time zone and a zero for its sign.
fn short_fields<let L: u32>(rest: Field, layout: Layout) -> Fields {
    // Safety: the parts below have fixed ranges in one mixed radix.
    let (parts, places) = unsafe { split_rest(rest, layout) };
    let field = |i: u32| parts[i] as Field;
    let clock = field(2) * 1000000 + field(3) * 1000 + field(4);
    // Without a time the month and the day end the text.
    let main = if layout.timed { (field(0) * 1000 + field(1)) * 1000000000 + clock } else { field(0) * 1000 + field(1) };
    assert(layout.timed | (clock == 0), "fields of a date");
    let zone = field(5) * 1000 + field(6);
    assert(layout.offset | (zone == 0), "time zone of a date");
    let unit = power_of_ten(small_word(layout.places + layout.point as Field));
    let bound = if layout.point { unit / 10 } else { 1 };
    places.assert_max_bit_size::<176>();
    (bound - 1 - places).assert_max_bit_size::<176>();
    let behind = 1 + 9 * layout.utc as Field + 999999 * layout.offset as Field;
    assert(rest == (main * unit + places) * behind + zone, "digits of a date");
    let moved = if L > 20 { places * power_of_ten(small_word(L as Field - 20 - layout.places)) } else { 0 };
    let (millis, others) = if L <= 23 { (moved * power_of_ten(if L > 20 { 23 - L } else { 0 }), 0) } else {
        let last = power_of_ten(L - 23);
        // Safety: the ranges of both parts accept one split.
        let (first, others) = unsafe { split_places(moved, last) };
        others.assert_max_bit_size::<176>();
        (last - 1 - others).assert_max_bit_size::<176>();
        assert(moved == first as Field * last + others, "places of the seconds");
        (first as Field, others)
    };
    Fields {
        month: parts[0], day: parts[1], hour: parts[2], minute: parts[3], second: parts[4],
        zone_hour: parts[5], zone_minute: parts[6], millis, precise: others == 0, places: moved,
    }
}

// The same for a text that does not fit in a field. `stop` is the end of the
// year and `zone` the start of the time zone.
fn long_fields<let L: u32>(scan: Scan<L>, layout: Layout, stop: u32, zone: u32) -> Fields {
    let read = |on: bool, at: u32| {
        let digit = if on { scan.text.get_unchecked(if on { at } else { 0 }) } else { 48 };
        digit - 48
    };
    let two = |on: bool, at: u32| 10 * read(on, at) + read(on, at + 1);
    let mut millis: Field = 0;
    let mut others: Field = 0;
    for i in 0..L { others += IS_PLACE[scan.states[i]] as Field; }
    let places = small_word(layout.places);
    for i in 0..3 {
        let place = read(i < places, stop + 16 + i);
        millis = millis * 10 + place as Field;
        others -= (place != 0) as Field;
    }
    Fields {
        month: two(scan.date, stop + 1), day: two(scan.date, stop + 4),
        hour: two(layout.timed, stop + 7), minute: two(layout.timed, stop + 10), second: two(layout.timed, stop + 13),
        zone_hour: two(layout.offset, zone + 1), zone_minute: two(layout.offset, zone + 4),
        millis, precise: others == 0, places: 0,
    }
}

// A year as 400 * cycle + 100 * century + 4 * leap + rest.
struct Year {
    value: Field,
    cycle: Field,
    century: Field,
    fours: Field,
    rest: Field,
}

unconstrained fn split_year(year: Field) -> (Field, Field, Field, Field) {
    let digits = decimal_digits(year);
    let last = digits[0] as u32 + 10 * digits[1] as u32 + 100 * digits[2] as u32 + 1000 * digits[3] as u32;
    let part = last % 400;
    ((year - part as Field) / 400, (part / 100) as Field, (part % 100 / 4) as Field, (part % 4) as Field)
}

// `value` is a year, or only its last four digits.
fn year_of(value: Field) -> Year {
    // Safety: the ranges of the parts accept one split.
    let (cycle, century, fours, rest) = unsafe { split_year(value) };
    cycle.assert_max_bit_size::<240>();
    century.assert_max_bit_size::<2>();
    rest.assert_max_bit_size::<2>();
    fours.assert_max_bit_size::<5>();
    (24 - fours).assert_max_bit_size::<5>();
    assert(value == 400 * cycle + 100 * century + 4 * fours + rest, "parts of a year");
    Year { value, cycle, century, fours, rest }
}

// The last four digits of a year in a longer text, and the year itself if it
// has at most twelve digits.
fn long_year<let L: u32>(scan: Scan<L>, start: u32, stop: u32, short: bool) -> Year {
    let mut last: Field = 0;
    for i in 0..4 {
        let digit = if scan.date { scan.text.get_unchecked(if scan.date { stop - 4 + i } else { 0 }) } else { 48 };
        last = last * 10 + digit as Field - 48;
    }
    let mut year = year_of(last);
    let mut value: Field = 0;
    for i in 0..13 {
        if short & (i >= start) & (i < stop) { value = value * 10 + scan.text.get_unchecked(i) as Field - 48; }
    }
    if short {
        year.cycle = (value - 100 * year.century - 4 * year.fours - year.rest) / 400;
        year.value = value;
    }
    year
}

// By month, with zeros for a number that is no month.
global MONTH_DAYS: [Field; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
global DAYS_BEFORE: [Field; 13] = [0, 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

impl<let L: u32> Scan<L> {
    /// The date or dateTime in the text. It has no class if the text is neither.
    pub(crate) fn calendar(self, date: bool) -> Calendar {
        let on = |flag: bool| self.date & flag;
        let layout = Layout {
            timed: on(self.flags[3]), point: on(self.flags[0]), places: if self.date { self.counts[2] } else { 0 },
            utc: on(self.flags[4]), offset: on(self.flags[5]) | on(self.flags[6]),
        };
        let behind = on(self.flags[6]);
        let negative = on(self.negative);
        let year_len = small_word(if self.date { self.counts[1] } else { 0 });
        let short = year_len <= 12;
        let start = negative as u32;
        let stop = start + year_len;
        let zone = self.text.len() - layout.utc as u32 - 6 * layout.offset as u32;
        let (year, fields) = if L > FIELD_DIGITS {
            (long_year(self, start, stop, short), long_fields(self, layout, stop, zone))
        } else {
            (year_of(if self.date { self.mantissa } else { 0 }),
                short_fields::<L>(if self.date { self.rest } else { 0 }, layout))
        };

        // Whether it is a leap year follows from the last digits.
        let whole_fours = year.rest == 0;
        let whole_century = whole_fours & (year.fours == 0);
        let whole_cycle = whole_century & (year.century == 0);
        let leap = whole_fours & (!whole_century | whole_cycle);
        let index = (if fields.month <= 12 { fields.month } else { 0 }) as u32;
        let month_days = small_word(MONTH_DAYS[index] + (leap & (index == 2)) as Field);
        let end_of_day = (fields.hour == 24) & (fields.minute == 0) & (fields.second == 0)
            & (fields.millis == 0) & fields.precise;
        let minutes = fields.zone_hour as u32 * 60 + fields.zone_minute as u32;
        let day = fields.day as u32;
        let valid = self.date & (layout.timed != date)
            & (day != 0) & (day <= month_days)
            & ((fields.hour <= 23) | end_of_day) & (fields.minute <= 59) & (fields.second <= 59)
            & (fields.zone_minute <= 59) & (minutes <= 840);

        // The leap years from year zero up to this one, or back to a negative one.
        let leaps = 24 * (4 * year.cycle + year.century) + year.fours + year.cycle;
        let before = 365 * year.value + leaps;
        let first = if negative { -before } else {
            before + !whole_fours as Field - !whole_century as Field + !whole_cycle as Field
        };
        let day_number = if short {
            first + DAYS_BEFORE[index] + (leap & (index > 2)) as Field + day as Field - 719529
        } else { 0 };
        let zoned = layout.utc | layout.offset;
        let ahead = if behind { -(minutes as Field) } else { minutes as Field };
        let value = if date { day_number } else {
            (day_number * 86400 + fields.hour as Field * 3600 + (fields.minute as Field - ahead) * 60
                + fields.second as Field) * 1000 + fields.millis
        };
        let representable = !negative & (year_len == 4) & (year.value != 0) & (fields.hour != 24)
            & fields.precise & !(date & zoned);
        let (class, key) = if !valid { class_key(CLASS_NONE, 0) }
            else if !representable { class_key(CLASS_UNREPRESENTABLE, 0) }
            else {
                class_key(
                    if date { CLASS_DATE } else if zoned { CLASS_DATE_TIME } else { CLASS_LOCAL_DATE_TIME },
                    (value + 0x8000000000000000) * 0x100000000000000000000000000000000000000000000,
                )
            };
        Calendar {
            class, key, zoned, behind, minutes, negative, year: if short { year.value } else { 0 }, day_number,
            year_len, month: fields.month as u32, day, month_days,
            hour: fields.hour as u32, minute: fields.minute as u32, second: fields.second as u32,
            fraction: stop + 16, zone, millis: small_word(fields.millis), precise: fields.precise,
            places: fields.places,
        }
    }
}

// The Unix day of a year with at most twelve digits. Shift it by 10^12, a whole
// number of cycles, so the divisions are unsigned.
unconstrained fn civil_day(year: i64, month: u32, day: u32) -> i64 {
    let shifted = (year + 1000000000000) as u64 - (month <= 2) as u64;
    let era = shifted / 400;
    let of_era = (shifted - era * 400) as u32;
    let from_march = if month > 2 { month - 3 } else { month + 9 };
    let days = of_era * 365 + of_era / 4 - of_era / 100 + (153 * from_march + 2) / 5 + day;
    era as i64 * 146097 + days as i64 - 365242500719469
}

#[test]
unconstrained fn civil_days_cover_every_cycle_and_sign() {
    assert_eq(civil_day(1970, 1, 1), 0);
    assert_eq(civil_day(1969, 12, 31), -1);
    assert_eq(civil_day(2000, 2, 29), 11016);
    assert_eq(civil_day(2000, 3, 1), 11017);
    assert_eq(civil_day(0, 1, 1), -719528);
    assert_eq(civil_day(-400, 1, 1), -719528 - 146097);
    assert_eq(civil_day(-1, 12, 31), -719529);
    assert_eq(civil_day(999999999999, 12, 31), 365242499280471);
    assert_eq(civil_day(-999999999999, 1, 1), -365242500719162);
}

unconstrained fn is_leap(year: i64) -> bool {
    ((year % 4 == 0) & (year % 100 != 0)) | (year % 400 == 0)
}

struct Reference {
    valid: bool,
    year: i64,
    month: u32,
    day: u32,
    clock: [u32; 3],
    places: [u8; 32],
    zone: u32,
    // Behind UTC, and minutes. None without a time zone.
    offset: Option<(bool, u32)>,
}

// The grammar in order, without states or positions that follow from a length.
unconstrained fn by_grammar(bytes: [u8; 32], len: u32, date: bool) -> Reference {
    let is = |i: u32, b: u8| if i < len { bytes[i] == b } else { false };
    let digit = |i: u32| if i < len { crate::term_key::digit(bytes[i]) } else { false };
    let mut out = Reference {
        valid: true, year: 0, month: 0, day: 0, clock: [0; 3], places: [48; 32], zone: 0, offset: Option::none(),
    };
    let two = |i: u32| (digit(i) & digit(i + 1), if digit(i) & digit(i + 1) { (bytes[i] - 48) as u32 * 10 + (bytes[i + 1] - 48) as u32 } else { 0 });
    let start = is(0, 45) as u32;
    let mut i = start;
    while digit(i) { out.year = out.year * 10 + (bytes[i] - 48) as i64; i += 1; }
    out.valid = (i >= start + 4) & ((i == start + 4) | !is(start, 48));
    let (a, month) = two(i + 1);
    let (b, day) = two(i + 4);
    out.valid = out.valid & is(i, 45) & a & is(i + 3, 45) & b & (month >= 1) & (month <= 12) & (day >= 1);
    out.month = month;
    out.day = day;
    let most = if month == 2 { 28 + is_leap(out.year) as u32 }
        else if (month == 4) | (month == 6) | (month == 9) | (month == 11) { 30 } else { 31 };
    out.valid = out.valid & (day <= most);
    if start == 1 { out.year = -out.year; }
    i += 6;
    if !date {
        let mut nonzero = false;
        for j in 0..3 {
            let (c, value) = two(i + 3 * j + 1);
            out.valid = out.valid & is(i + 3 * j, if j == 0 { 84 } else { 58 }) & c & (value <= if j == 0 { 24 } else { 59 });
            out.clock[j] = value;
            nonzero = nonzero | ((j > 0) & (value != 0));
        }
        i += 9;
        if is(i, 46) {
            i += 1;
            out.valid = out.valid & digit(i);
            let first = i;
            while digit(i) {
                nonzero = nonzero | (bytes[i] != 48);
                out.places[i - first] = bytes[i];
                i += 1;
            }
        }
        out.valid = out.valid & ((out.clock[0] < 24) | !nonzero);
    }
    out.zone = i;
    if is(i, 90) {
        out.offset = Option::some((false, 0));
        i += 1;
    } else if is(i, 43) | is(i, 45) {
        let (c, hours) = two(i + 1);
        let (d, minutes) = two(i + 4);
        out.valid = out.valid & c & is(i + 3, 58) & d & (minutes < 60) & (hours * 60 + minutes <= 840);
        out.offset = Option::some((is(i, 45), hours * 60 + minutes));
        i += 6;
    }
    out.valid = out.valid & (i == len);
    out
}

unconstrained fn agrees<let L: u32>(bytes: [u8; 32], len: u32, date: bool) -> bool {
    let mut held = [0; L];
    for i in 0..32 { if i < L { held[i] = bytes[i]; } }
    let c = scan(BoundedVec::<u8, L>::from_parts_unchecked(held, len)).calendar(date);
    let r = by_grammar(bytes, len, date);
    assert_eq(c.class != CLASS_NONE, r.valid);
    if r.valid {
        let short = (r.year < 1000000000000) & (r.year > -1000000000000);
        let size = if r.year < 0 { -r.year } else { r.year };
        assert_eq(c.year, if short { size as u64 as Field } else { 0 });
        let day = if short { civil_day(r.year, r.month, r.day) } else { 0 };
        assert_eq(c.day_number, if day < 0 { -((-day) as u64 as Field) } else { day as u64 as Field });
        assert((c.month == r.month) & (c.day == r.day) & (c.zone == r.zone));
        assert_eq([c.hour, c.minute, c.second], r.clock);
        assert_eq(c.zoned, r.offset.is_some());
        let offset = r.offset.unwrap_or((false, 0));
        assert_eq((c.behind, c.minutes), offset);
        let mut places: Field = 0;
        let mut precise = true;
        for i in 0..32 {
            if i + 20 < L { places = places * 10 + r.places[i] as Field - 48; }
            precise = precise & ((i < 3) | (r.places[i] == 48));
        }
        assert_eq(c.precise, precise);
        assert_eq(c.millis, (r.places[0] - 48) as u32 * 100 + (r.places[1] - 48) as u32 * 10 + (r.places[2] - 48) as u32);
        if L == 40 { assert_eq(c.places, places); }
        let zoned = r.offset.is_some();
        let representable = (bytes[0] != 45) & (r.year > 0) & (r.year < 10000) & (r.clock[0] < 24) & precise
            & !(date & zoned);
        let class = if !representable { CLASS_UNREPRESENTABLE } else if date { CLASS_DATE }
            else if zoned { CLASS_DATE_TIME } else { CLASS_LOCAL_DATE_TIME };
        assert_eq(c.class, class);
        if representable {
            let shift = if offset.0 { offset.1 as i64 } else { -(offset.1 as i64) };
            let value = if date { day } else {
                (day * 86400 + r.clock[0] as i64 * 3600 + (r.clock[1] as i64 + shift) * 60 + r.clock[2] as i64) * 1000
                    + c.millis as i64
            };
            let biased = (value as u64) ^ 0x8000000000000000;
            assert_eq(c.key, class_key(class, biased as Field * 0x100000000000000000000000000000000000000000000).1);
        }
    }
    r.valid
}

// Replace, insert and remove every byte of some texts, each with every byte
// that has its own class or can move a field over a bound.
#[test]
unconstrained fn automaton_agrees_with_the_grammar_near_dates() {
    let alphabet: [u8; 13] = [0, 48, 49, 50, 51, 54, 57, 45, 43, 46, 58, 84, 90];
    let texts: [[u8; 28]; 6] = [
        "2024-02-29T23:59:59.1230Z\0\0\0".as_bytes(), "-0400-12-31T24:00:00.0-14:00".as_bytes(),
        "2100-02-28+01:30\0\0\0\0\0\0\0\0\0\0\0\0".as_bytes(), "123456789012-06-30T00:00:00\0".as_bytes(),
        "0004-02-29\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0".as_bytes(), "1970-01-01T12:34:56.78901\0\0\0".as_bytes(),
    ];
    let mut valid = 0;
    for text in texts {
        let mut len = 0;
        for b in text { len += (b != 0) as u32; }
        for at in 0..len + 1 {
            for change in 0..2 {
                for b in alphabet {
                    let mut bytes = [0; 32];
                    let mut size = 0;
                    for i in 0..len + 1 {
                        if i == at { bytes[size] = b; size += 1; }
                        if (i < len) & ((change == 1) | (i != at)) { bytes[size] = text[i]; size += 1; }
                    }
                    for date in [false, true] { valid += agrees::<40>(bytes, size, date) as u32; }
                }
            }
            let mut bytes = [0; 32];
            for i in 0..len { if i < at { bytes[i] = text[i]; } else if i > at { bytes[i - 1] = text[i]; } }
            if at < len { for date in [false, true] { valid += agrees::<80>(bytes, len - 1, date) as u32; } }
        }
        let mut bytes = [0; 32];
        for i in 0..28 { bytes[i] = text[i]; }
        for date in [false, true] {
            assert_eq(agrees::<40>(bytes, len, date), agrees::<80>(bytes, len, date));
        }
    }
    assert(valid > 200);
}

// The walk for numbers and the longer one give the same number.
#[test]
unconstrained fn both_walks_read_the_same_number() {
    let alphabet: [u8; 7] = [0, 48, 57, 43, 45, 46, 101];
    for len in 0..6 {
        let mut total = 1;
        for _ in 0..len { total = total * 7; }
        for word in 0..total {
            let mut rest = word;
            let mut bytes: [u8; 6] = [0; 6];
            for i in 0..len { bytes[i] = alphabet[rest % 7]; rest = rest / 7; }
            let text = BoundedVec::from_parts_unchecked(bytes, len);
            let a = crate::term_number::read(text);
            let b = scan(text).number();
            assert_eq(a.valid, b.valid);
            assert_eq([a.signed, a.negative], [b.signed, b.negative]);
            if a.valid {
                assert_eq([a.point, a.exponent, a.exponent_negative], [b.point, b.exponent, b.exponent_negative]);
                assert_eq([a.digits, a.fraction, a.significant], [b.digits, b.fraction, b.significant]);
            }
            assert_eq([a.power, a.mantissa], [b.power, b.mantissa]);
        }
    }
}
