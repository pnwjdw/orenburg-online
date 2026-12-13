//! Read the parallel DenseNodes columns without keeping a copy of them.

use super::*;

pub(super) fn decode<'data>(
    group: &'data [u8],
    context: &Context<'data>,
    tags: &mut Vec<Tag<'data>>,
    visit: &mut impl for<'view> FnMut(Primitive<'data, 'view>) -> io::Result<()>,
) -> io::Result<()> {
    let data_column = |number| column(embedded(Fields::new(group), 2), number);
    let node_count = data_column(1).try_fold(0, |count, id| id.map(|_| count + 1))?;
    validate_dense_info(group, context, node_count)?;
    let mut visible = info_column(group, 6);
    let mut lats = data_column(8);
    let mut lons = data_column(9);
    let mut keys_vals = data_column(10).peekable();
    let has_tags = keys_vals.peek().is_some();
    let (mut id, mut lat, mut lon) = (0, 0, 0);
    for raw_id in data_column(1) {
        let id = delta(&mut id, raw_id?)?;
        let lat = delta(&mut lat, next(&mut lats)?)?;
        let lon = delta(&mut lon, next(&mut lons)?)?;
        tags.clear();
        if has_tags {
            for_node(&mut keys_vals, context, tags)?;
        }
        let visible = visible
            .next()
            .transpose()?
            .map(boolean)
            .transpose()?
            .unwrap_or(true);
        visit(Primitive::Node(Node {
            id,
            location: context.location(lat, lon)?,
            tags,
            visible,
        }))?;
    }
    end(&mut lats)?;
    end(&mut lons)?;
    end(&mut keys_vals)
}

fn for_node<'a>(
    source: &mut impl Iterator<Item = io::Result<u64>>,
    context: &Context<'a>,
    tags: &mut Vec<Tag<'a>>,
) -> io::Result<()> {
    loop {
        let key = index(next(source)?)?;
        if key == 0 {
            return Ok(());
        }
        let value = index(next(source)?)?;
        push(tags, context.tag(key, value)?)?;
    }
}

fn index(raw: u64) -> io::Result<u32> {
    u32::try_from(int32(raw)?).map_err(|_| invalid("Отрицательный индекс DenseNodes OSM"))
}

fn info_column(group: &[u8], number: u32) -> impl Iterator<Item = io::Result<u64>> {
    column(embedded(embedded(Fields::new(group), 2), 5), number)
}

fn validate_dense_info(group: &[u8], context: &Context<'_>, node_count: usize) -> io::Result<()> {
    for number in 1..=6 {
        let mut count = 0;
        let mut last = 0;
        for raw in info_column(group, number) {
            let raw = raw?;
            count += 1;
            if count > node_count {
                return Err(invalid("В DenseInfo OSM есть лишние значения"));
            }
            match number {
                1 => {
                    int32(raw)?;
                }
                2 => context.timestamp(delta(&mut last, raw)?)?,
                3 => {
                    delta(&mut last, raw)?;
                }
                4 | 5 => {
                    i32::try_from(zigzag(raw))
                        .map_err(|_| invalid("Разность DenseInfo OSM не помещается в sint32"))?;
                    let value = i32::try_from(delta(&mut last, raw)?)
                        .map_err(|_| invalid("Сумма DenseInfo OSM не помещается в sint32"))?;
                    if number == 5 {
                        let user = u32::try_from(value)
                            .map_err(|_| invalid("Отрицательный индекс автора DenseInfo OSM"))?;
                        context.string(user)?;
                    }
                }
                6 => {
                    boolean(raw)?;
                }
                _ => {}
            }
        }
        if count != 0 && count != node_count {
            return Err(invalid(
                "Столбец DenseInfo OSM короче столбца идентификаторов",
            ));
        }
    }
    Ok(())
}
