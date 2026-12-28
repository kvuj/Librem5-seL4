//! rustc --edition 2021 --test -O tests/map.rs -o build/map-test && build/map-test
//! With MAP_TILES=<folder with z_x_y.mvt> and MAP_VIEWS="east,north,size ..." it draws pictures there.
#[path = "../src/gfx.rs"]
#[allow(dead_code)]
mod gfx;
#[path = "../src/map.rs"]
mod map;
#[path = "../src/places.rs"]
mod places;

use map::{draw, Canvas, Lists, Tile, View};
use places::{encode, place, plain, read, Place};
use std::collections::HashMap;

const W: usize = 1080;
const H: usize = 1680;

struct Studio {
    pixels: Vec<u32>,
    cover: Vec<f32>,
    lists: Box<Lists>,
}

impl Studio {
    fn new() -> Studio {
        let lists = unsafe { Box::<Lists>::new_zeroed().assume_init() };
        Studio { pixels: vec![0; W * H], cover: vec![0.0; (W + 2) * H], lists }
    }
    fn draw(&mut self, view: View, tiles: &HashMap<(u32, u32, u32), Vec<u8>>) {
        let mut canvas = Canvas::new(&mut self.pixels, &mut self.cover, W, H);
        draw(&mut canvas, &mut self.lists, &view, |tile: Tile| tiles.get(&(tile.z, tile.x, tile.y)).map(|data| &data[..]));
        assert!(self.cover.iter().all(|&part| part == 0.0), "something is left over");
    }
    fn at(&self, x: usize, y: usize) -> u32 {
        self.pixels[y * W + x]
    }
}

// Make tiles.

fn number(mut n: u64) -> Vec<u8> {
    let mut out = vec![];
    while n > 127 { out.push(n as u8 | 128); n >>= 7 }
    out.push(n as u8); out
}
fn bytes(field: u64, data: &[u8]) -> Vec<u8> {
    [number(field << 3 | 2), number(data.len() as u64), data.to_vec()].concat()
}
fn path(points: &[(i32, i32)], close: bool) -> Vec<u8> {
    let zigzag = |n: i32| number(((n << 1) ^ (n >> 31)) as u32 as u64);
    let mut out = vec![9]; let mut last = (0, 0);
    for (i, &(x, y)) in points.iter().enumerate() {
        if i == 1 { out.extend(number((points.len() as u64 - 1) << 3 | 2)) }
        out.extend(zigzag(x - last.0)); out.extend(zigzag(y - last.1)); last = (x, y);
    }
    if close { out.push(15) }
    out
}
/// A layer with one feature for each entry: its kind (1 point, 2 line, 3 area), tags and points.
fn layer(name: &str, features: &[(u8, &[(&str, &str)], &[(i32, i32)])]) -> Vec<u8> {
    let (mut out, mut keys, mut values) = (bytes(1, name.as_bytes()), vec![], vec![]);
    for (kind, tags, points) in features {
        let mut list = vec![];
        for (key, value) in *tags {
            list.extend(number(keys.len() as u64)); list.extend(number(keys.len() as u64));
            keys.push(bytes(3, key.as_bytes())); values.push(bytes(4, &bytes(1, value.as_bytes())));
        }
        out.extend(bytes(2, &[bytes(2, &list), vec![24, *kind], bytes(4, &path(points, *kind == 3))].concat()));
    }
    out.extend(keys.concat()); out.extend(values.concat()); out.extend([40]); out.extend(number(4096));
    bytes(3, &out)
}

#[test]
fn shapes_are_where_they_belong() {
    // The world is 1024 pixels wide, its middle at (540, 840): one unit is a quarter of a pixel.
    let square = [(1024, 1024), (2048, 1024), (2048, 2048), (1024, 2048)];
    let tile = [
        layer("ocean", &[(3, &[], &[(0, 0), (4096, 0), (4096, 2000), (0, 2000)])]),
        layer("land", &[(3, &[("kind", "forest")], &square), (3, &[("kind", "unknown thing")], &[(3000, 3000), (4000, 3000), (4000, 4000)])]),
        layer("streets", &[(2, &[("kind", "motorway")], &[(0, 3000), (4096, 3000)])]),
    ].concat();
    let mut studio = Studio::new();
    studio.draw(View { x: 0.5, y: 0.5, size: 1024.0 }, &HashMap::from([((0, 0, 0), tile)]));
    let at = |x: usize, y: usize| studio.at(28 + x / 4, 328 + y / 4);
    assert_eq!((at(100, 100), at(1100, 1100), at(2000, 1990), at(2100, 1100)), (0xa6cfe6, 0xb9dab0, 0xb9dab0, 0xa6cfe6));
    assert_eq!((at(1100, 2030), at(3000, 2100), at(3900, 3500)), (0xb9dab0, 0xf4f1ea, 0xf4f1ea));
    assert!(![0xf4f1ea, 0xa6cfe6].contains(&at(2000, 3000)));
    assert_eq!((studio.at(20, 900), studio.at(500, 320)), (0xdedbd5, 0xdedbd5)); // beyond the world
}

/// The coverage of borders is right: a slanted line's area is what it should be.
#[test]
fn borders_are_smooth() {
    let triangle = [(1001, 1003), (3001, 1503), (1501, 3103)];
    let mut studio = Studio::new();
    studio.draw(View { x: 0.5, y: 0.5, size: 1024.0 }, &HashMap::from([((0, 0, 0), layer("ocean", &[(3, &[], &triangle)]))]));
    let red = |pixel: u32| (pixel >> 16) as f64;
    let sum: f64 = studio.pixels.iter().filter(|&&p| p != 0xdedbd5).map(|&p| (0xf4 as f64 - red(p)) / (0xf4 - 0xa6) as f64).sum();
    let area = (2000.0 * 2100.0 - 500.0 * 500.0) / 2.0 / 16.0;
    assert!((sum - area).abs() < area * 0.004, "{sum} instead of {area}");
}

#[test]
fn a_larger_or_smaller_tile_helps_out() {
    let half = |right: bool| { let x = right as i32 * 2048; layer("ocean", &[(3, &[], &[(x, 0), (x + 2048, 0), (x + 2048, 4096), (x, 4096)])]) };
    let mut studio = Studio::new();
    let view = View { x: 0.25, y: 0.25, size: 2000.0 }; // level 1: 1000 pixels
    studio.draw(view, &HashMap::from([((0, 0, 0), half(false))]));
    assert_eq!((studio.at(540, 840), studio.at(1035, 840), studio.at(1045, 840)), (0xa6cfe6, 0xa6cfe6, 0xf4f1ea));
    studio.draw(view, &HashMap::from([((2, 0, 0), half(true)), ((2, 1, 1), half(false))]));
    assert_eq!((studio.at(200, 500), studio.at(100, 500), studio.at(600, 1000), studio.at(1000, 1000)), (0xf4f1ea, 0xf4f1ea, 0xa6cfe6, 0xf4f1ea));
}

/// The same coast in the tiles of all levels, drawn while the map grows: it must always be at its place.
#[test]
fn a_change_of_level_does_not_move_anything() {
    let (x, y) = (0.5203, 0.3351); // where a corner of the land is
    let mut tiles = HashMap::new();
    for z in 0..=14u32 {
        let count = (1u32 << z) as f64;
        let (left, top) = ((x * count) as u32, (y * count) as u32);
        for (tx, ty) in [(left, top), (left + 1, top), (left, top + 1), (left + 1, top + 1), (left.wrapping_sub(1), top), (left, top.wrapping_sub(1)), (left.wrapping_sub(1), top.wrapping_sub(1))] {
            let place = |at: f64, tile: u32| (((at * count - tile as f64) * 4096.0).round() as i32).clamp(0, 4096);
            let (a, b) = (place(x, tx), place(y, ty));
            tiles.insert((z, tx, ty), layer("ocean", &[(3, &[], &[(0, 0), (a, 0), (a, b), (0, b)])]));
        }
    }
    let mut studio = Studio::new();
    let (mut size, mut levels) = (2000.0, vec![]);
    while size < 2f64.powi(24) {
        // The corner is 100 to the right of the middle and 90 below it.
        let view = View { x: x - 100.0 / size, y: y - 90.0 / size, size };
        for missing in [false, true] {
            let level = view.tiles(W, H).next().unwrap().z;
            levels.push(level);
            // Without this level a larger tile helps out, as while two fingers move.
            let have: HashMap<_, _> = tiles.iter().filter(|(tile, _)| !missing || tile.0 != level).map(|(tile, data)| (*tile, data.clone())).collect();
            studio.draw(view, &have);
            let sea = 0xa6cfe6;
            let row = (0..W - 1).filter(|&i| (studio.at(i, 900) == sea) != (studio.at(i + 1, 900) == sea)).min_by_key(|&i| i.abs_diff(640));
            let column = (0..H - 1).filter(|&i| (studio.at(600, i) == sea) != (studio.at(600, i + 1) == sea)).min_by_key(|&i| i.abs_diff(930));
            let near = |at: Option<usize>, want: usize| at.is_some_and(|at| at.abs_diff(want) <= 2);
            assert!(near(row, 640) && near(column, 930), "{size} {level} {missing}: {row:?} {column:?}");
        }
        size *= 1.13;
    }
    levels.dedup();
    assert!(levels.len() >= 12, "{levels:?}");
}

#[test]
fn names_do_not_cover_each_other() {
    let dark = |studio: &Studio| studio.pixels.iter().filter(|&&p| p == 0x222222).count();
    let city = |name, at| (1, vec![("kind", "city"), ("name", name)], vec![at]);
    let draw = |cities: Vec<(u8, Vec<(&str, &str)>, Vec<(i32, i32)>)>| {
        let list: Vec<_> = cities.iter().map(|(kind, tags, points)| (*kind, &tags[..], &points[..])).collect();
        let mut studio = Studio::new();
        studio.draw(View { x: 0.5, y: 0.5, size: 1024.0 }, &HashMap::from([((0, 0, 0), layer("place_labels", &list))]));
        dark(&studio)
    };
    let one = draw(vec![city("Zürich", (2048, 2048))]);
    assert!(one > 600, "{one}");
    assert_eq!(draw(vec![city("Zürich", (2048, 2048)), city("Zurich", (2100, 2060))]), one);
    assert_eq!(draw(vec![city("Zürich", (2048, 2048)), city("Zurich", (2100, 900))]), one); // the same name again
    assert!(draw(vec![city("Zürich", (2048, 2048)), city("Bern", (2100, 900))]) > one + 300);
    assert_eq!(draw(vec![city("東京", (2048, 2048))]), 0);
    assert_eq!(draw(vec![(1, vec![("kind", "city"), ("name", "東京"), ("name_en", "Zurich")], vec![(2048, 2048)])]), one);
}

/// Whatever a server sends, the program goes on.
#[test]
fn damaged_tiles() {
    let good = [
        layer("streets", &[(2, &[("kind", "motorway")], &[(0, 0), (4096, 3000), (5, 5)])]),
        layer("street_labels", &[(2, &[("kind", "motorway"), ("name", "A 1")], &[(0, 0), (4096, 3000)])]),
        layer("place_labels", &[(1, &[("kind", "city"), ("name", "Bern")], &[(100, 100)])]),
        layer("land", &[(3, &[("kind", "forest")], &[(1024, 1024), (2048, 1024), (2048, 2048)])]),
    ].concat();
    let mut seed = 7u32;
    let mut random = || { seed = seed.wrapping_mul(1103515245).wrapping_add(12345); (seed >> 8) as usize };
    let mut studio = Studio::new();
    for i in 0..3000 {
        let mut tile = good.clone();
        for _ in 0..1 + i % 4 { let at = random() % tile.len(); tile[at] = random() as u8 }
        if i % 5 == 0 { tile.truncate(random() % good.len()) }
        let mut canvas = Canvas::new(&mut studio.pixels, &mut studio.cover, 200, 200);
        draw(&mut canvas, &mut studio.lists, &View { x: 0.5, y: 0.5, size: 1024.0 }, |_| Some(&tile));
    }
}

#[test]
fn places_on_the_map() {
    let near = |(x, y): (f64, f64), (a, b): (f64, f64)| assert!((x - a).abs() < 1e-9 && (y - b).abs() < 1e-9, "{x} {y}");
    near(place(0.0, 0.0), (0.5, 0.5));
    for (north, east) in [(48.8566f64, 2.3522), (-33.8688, 151.2093), (84.9, -179.0), (0.001, 10.0), (-85.0, 180.0)] {
        let y = 0.5 - (north.to_radians().sin()).atanh() / std::f64::consts::TAU;
        near(place(north, east), ((east + 180.0) / 360.0, y));
    }
}

#[test]
fn letters_without_accents() {
    let text = |s: &str| s.chars().map(|c| plain(c).map_or('?', |c| c as char)).collect::<String>();
    assert_eq!(text("Zürich Çà Łódź Šibenik Ångström Đakovo L’Île Œuvre İzmir Žilina Þór ÿ"), "Zurich Ca Lodz Sibenik Angstrom Dakovo L'Ile Ouvre Izmir Zilina Tor y");
    assert_eq!(text("東"), "?");
}

#[test]
fn answers_of_the_search() {
    let json = r#"[{"place_id":88,"licence":"Data © OpenStreetMap","lat":"48.8582599","lon":"2.2945006","class":"man_made","importance":0.7,
        "name":"Tour \"Eiffel\"","display_name":"Tour Eiffel, 5, Avenue Anatole France, Paris \u00cele-de-France","address":{"a":[1,{"lat":"9"}]},
        "boundingbox":["48.8574753","48.8590453","2.2933084","2.2956897"]},{"lon":-1.5,"lat":47.25,"display_name":"B","ok":true},{"display_name":"no place"}]"#;
    let mut places = [Place::NONE; 5];
    assert_eq!(read(json, &mut places), Some(2));
    assert_eq!(places[0].name(), "Tour Eiffel, 5, Avenue Anatole France, Paris Ile-de-France");
    let (x, y) = place(48.8582599, 2.2945006);
    assert_eq!((places[0].x, places[0].y), (x, y));
    assert!((places[0].extent - 6.6e-6).abs() < 1e-6, "{}", places[0].extent);
    assert_eq!((places[1].name(), places[1].x), ("B", 178.5 / 360.0));
    assert_eq!(read(" [ ] ", &mut places), Some(0));
    for bad in ["", "{}", "[", "[{", r#"[{"lat""#, r#"[{"lat":"#, r#"[{"lat":"1"#, r#"{"error":"no"}"#, r#"[{"display_name":"\u12"}]"#, "[5]"] {
        assert!(read(bad, &mut places).unwrap_or(0) == 0, "{bad}");
    }
    for i in 0..json.len() { if json.is_char_boundary(i) { read(&json[..i], &mut places); } }
    let photon = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"osm_id":70,"type":"house","housenumber":"10","street":"Rue de Rivoli",
        "city":"Paris","state":"Île","country":"France"},"geometry":{"type":"Point","coordinates":[2.3604077,48.8554814]}},
        {"geometry":{"coordinates":[2.32,48.85],"type":"Point"},"type":"Feature","properties":{"name":"Paris","city":"Paris","country":"France","extent":[2.22,48.9,2.47,48.81],"extra":{"name":"no"}}},
        {"type":"Feature","properties":{"name":"without a place"}},{"type":"Feature","properties":{"name":"Louvre \u00c0","street":"Quai"},"geometry":{"coordinates":[-2,1]}}]}"#;
    places = [Place::NONE; 5];
    assert_eq!(read(photon, &mut places), Some(3));
    assert_eq!([0, 1, 2].map(|i| places[i].name()), ["10 Rue de Rivoli, Paris, France", "Paris, France", "Louvre A, Quai"]);
    assert_eq!(((places[0].x, places[0].y), places[0].extent), (place(48.8554814, 2.3604077), 0.0));
    assert!((places[1].extent - 0.25 / 360.0).abs() < 1e-9 && places[2].x == 178.0 / 360.0, "{}", places[1].extent);
    assert_eq!(read(photon, &mut places[..2]), Some(2));
    assert_eq!(read(r#"{"type":"FeatureCollection","features":[]}"#, &mut places), Some(0));
    for i in 0..photon.len() { if photon.is_char_boundary(i) { assert_eq!(read(&photon[..i], &mut places), None) } }
    let mut out = [0; 40];
    let length = encode("Rue d'Ulm 45, é", &mut out);
    assert_eq!(&out[..length], b"Rue%20d%27Ulm%2045%2C%20%C3%A9");
}

#[test]
fn pictures() {
    let Ok(folder) = std::env::var("MAP_TILES") else { return };
    let mut tiles = HashMap::new();
    for file in std::fs::read_dir(&folder).unwrap().flatten() {
        let name = file.file_name().into_string().unwrap();
        let Some(name) = name.strip_suffix(".mvt") else { continue };
        let n: Vec<u32> = name.split('_').map(|n| n.parse().unwrap()).collect();
        tiles.insert((n[0], n[1], n[2]), std::fs::read(file.path()).unwrap());
    }
    let mut studio = Studio::new();
    for (i, view) in std::env::var("MAP_VIEWS").unwrap().split(' ').enumerate() {
        let n: Vec<f64> = view.split(',').map(|n| n.parse().unwrap()).collect();
        let (x, y) = place(n[1], n[0]);
        let start = std::time::Instant::now();
        studio.draw(View { x, y, size: n[2] }, &tiles);
        println!("{view}: {:?}", start.elapsed());
        let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
        studio.pixels.iter().for_each(|p| out.extend(&p.to_be_bytes()[1..]));
        std::fs::write(format!("{folder}/view{i}.ppm"), out).unwrap();
    }
}
