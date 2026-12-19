# Country borders

`countries_110m.bin` holds the outer rings of every country in Natural Earth's
1:110m Admin 0 countries (public domain, https://www.naturalearthdata.com/),
coordinates rounded to 0.01 degrees. Arnis reads it to pick a country's road sign
style (`src/country.rs`).

Format, little-endian: `CTRY`, u16 country count; per country two ASCII bytes
(ISO 3166-1 alpha-2), u16 ring count; per ring u16 point count, then per point
i16 longitude and i16 latitude in hundredths of a degree.
