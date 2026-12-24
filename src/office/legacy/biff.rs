//! BIFF8 cached cell values. Keep a sparse page at a time. In particular,
//! DIMENSIONS and the shared-string count never drive an allocation.
use super::*;
use workbook::Grid;

fn next<'a>(data: &mut &'a [u8]) -> Result<(u16, &'a [u8])> {
    let id = word(data, 0)?;
    let end = 4 + word(data, 2)? as usize;
    let payload = data.get(4..end).context(INVALID)?;
    *data = &data[end..];
    Ok((id, payload))
}

struct Strings<'a> {
    current: &'a [u8],
    next: &'a [u8],
}
impl Strings<'_> {
    fn resume(&mut self) -> Result<()> {
        let (kind, value) = next(&mut self.next)?;
        ensure!(kind == 0x3c && !value.is_empty(), INVALID);
        self.current = value;
        Ok(())
    }

    fn byte(&mut self) -> Result<u8> {
        if self.current.is_empty() {
            self.resume()?;
        }
        let (first, rest) = self.current.split_first().context(INVALID)?;
        self.current = rest;
        Ok(*first)
    }

    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes([self.byte()?, self.byte()?]))
    }

    fn string(&mut self, count: usize) -> Result<String> {
        let flags = self.byte()?;
        let runs = if flags & 8 != 0 {
            self.word()? as usize
        } else {
            0
        };
        let extra = if flags & 4 != 0 {
            self.word()? as usize | ((self.word()? as usize) << 16)
        } else {
            0
        };
        let mut utf16 = flags & 1 != 0;
        let mut units = Vec::new();
        for _ in 0..count {
            // A CONTINUE record begins with a new encoding flag only when
            // it interrupts the character array, not the format runs.
            if self.current.is_empty() {
                self.resume()?;
                utf16 = self.byte()? & 1 != 0;
            }
            let u = if utf16 {
                self.word()?
            } else {
                self.byte()? as u16
            };
            if units.len() < 769 {
                units.push(u);
            }
        }
        let mut skip = runs * 4 + extra;
        while skip != 0 {
            if self.current.is_empty() {
                self.resume()?;
            }
            let n = self.current.len().min(skip);
            self.current = &self.current[n..];
            skip -= n;
        }
        Ok(clipped(&String::from_utf16_lossy(&units), 768))
    }
}

pub(super) fn read(bytes: &[u8], out: &mut Output<'_>) -> Result<()> {
    let mut rest = bytes;
    let mut names = Vec::new();
    let mut shared = Vec::new();
    let mut styles = Vec::new();
    let mut old = false;
    let mut epoch = false;
    while rest.len() >= 4 {
        out.check()?;
        let (id, data) = next(&mut rest)?;
        match id {
            0x0809 => old = word(data, 0)? < 0x600,
            0x002f => bail!(INVALID),
            0x0022 => epoch = word(data, 0)? != 0,
            0x0085 if data.get(5) == Some(&0) => {
                let count = *data.get(6).context(INVALID)? as usize;
                let name = if old {
                    encoding_rs::WINDOWS_1252
                        .decode_without_bom_handling(data.get(7..7 + count).context(INVALID)?)
                        .0
                        .into_owned()
                } else {
                    Strings {
                        current: &data[7..],
                        next: &[],
                    }
                    .string(count)?
                };
                ensure!(names.len() < 512, LIMIT);
                names.push((name, dword(data, 0)?));
            }
            0x00e0 => {
                ensure!(styles.len() < 65536, LIMIT);
                styles.push(matches!(word(data,2)?,14..=17|22|27..=31|34..=36|50..=58));
            }
            0x00fc => {
                let count = dword(data, 4)?;
                let mut input = Strings {
                    current: &data[8..],
                    next: rest,
                };
                let mut budget = 8 * MIB;
                for _ in 0..count {
                    out.check()?;
                    let len = input.word()?;
                    let value = input.string(len as usize)?;
                    budget = budget.checked_sub(value.len() + 32).context(LIMIT)?;
                    shared.push(value);
                }
                rest = input.next;
            }
            0x000a => break,
            _ => (),
        }
    }
    let mut visited = 0usize;
    for (name, offset) in names {
        let mut grid = Grid::new(&name);
        let mut row_data = bytes.get(offset..).context(INVALID)?;
        let mut string_cell = None;
        while row_data.len() >= 4 {
            out.check()?;
            let (kind, data) = next(&mut row_data)?;
            visited += data.len() + 4;
            ensure!(visited <= bytes.len(), INVALID);
            match kind {
                0x000a => break,
                0x0207 => {
                    if let Some((r, c)) = string_cell.take() {
                        let count = word(data, 0)? as usize;
                        let value = Strings {
                            current: &data[2..],
                            next: row_data,
                        }
                        .string(count)?;
                        grid.add(r, c, &value, out)?;
                    }
                    continue;
                }
                0x0203 | 0x0204 | 0x0205 | 0x027e | 0x00fd | 0x00bd | 0x0006 => (),
                _ => continue,
            }
            let r = word(data, 0)? as usize;
            let c = word(data, 2)? as usize;
            let format = |style: u16, x: f64| {
                if styles.get(style as usize) == Some(&true)
                    && let Some(s) = workbook::date(x, epoch)
                {
                    return s;
                }
                x.to_string()
            };
            if kind == 0x00bd {
                let fields = data.get(4..data.len() - 2).context(INVALID)?;
                for (index, item) in fields.as_chunks::<6>().0.iter().enumerate() {
                    grid.add(
                        r,
                        c + index,
                        &format(word(item, 0)?, rk(dword(item, 2)? as u32)),
                        out,
                    )?;
                }
                continue;
            }
            let style = word(data, 4)?;
            let value = match kind {
                0x00fd => shared.get(dword(data, 6)?).context(INVALID)?.clone(),
                0x0204 => {
                    let count = word(data, 6)? as usize;
                    if old {
                        encoding_rs::WINDOWS_1252
                            .decode_without_bom_handling(data.get(8..8 + count).context(INVALID)?)
                            .0
                            .into_owned()
                    } else {
                        Strings {
                            current: &data[8..],
                            next: row_data,
                        }
                        .string(count)?
                    }
                }
                0x0205 => {
                    let flag = word(data, 6)?;
                    if flag >= 256 {
                        "#ERROR"
                    } else if flag == 0 {
                        "FALSE"
                    } else {
                        "TRUE"
                    }
                    .to_owned()
                }
                0x027e => format(style, rk(dword(data, 6)? as u32)),
                0x0006 if word(data, 12)? == 0xffff => match data[6] {
                    0 => {
                        string_cell = Some((r, c));
                        continue;
                    }
                    1 if data[8] == 0 => "FALSE".to_owned(),
                    1 => "TRUE".to_owned(),
                    2 => "#ERROR".to_owned(),
                    _ => continue,
                },
                _ => format(
                    style,
                    f64::from_le_bytes(data.get(6..14).context(INVALID)?.try_into()?),
                ),
            };
            grid.add(r, c, &value, out)?;
        }
        grid.finish(out)?;
    }
    Ok(())
}

fn rk(value: u32) -> f64 {
    let number = if value & 2 != 0 {
        f64::from((value as i32) >> 2)
    } else {
        f64::from_bits(u64::from(value & !3) << 32)
    };
    if value & 1 != 0 {
        number / 100.
    } else {
        number
    }
}
