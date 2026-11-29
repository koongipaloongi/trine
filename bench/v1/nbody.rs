#[derive(Clone, Copy)]
struct Body { x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64, mass: f64 }
const PI: f64 = 3.141592653589793;
fn solar() -> Vec<Body> {
    let sm = 4.0 * PI * PI; let dp = 365.24;
    let b = |x, y, z, vx: f64, vy: f64, vz: f64, m: f64| Body { x, y, z, vx: vx * dp, vy: vy * dp, vz: vz * dp, mass: m * sm };
    vec![
        Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, mass: sm },
        b(4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694, 0.00769901118419740425, -0.0000690460016972063023, 0.000954791938424326609),
        b(8.34336671824457987, 4.12479856412430479, -0.403523417114321381, -0.00276742510726862411, 0.00499852801234917238, 0.0000230417297573763929, 0.000285885980666130812),
        b(12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618, 0.00237847173959480950, -0.0000296589568540237556, 0.0000436624404335156298),
        b(15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322, 0.00162824170038242295, -0.0000951592254519715870, 0.0000515138902046611451),
    ]
}
fn energy(bs: &[Body]) -> f64 {
    let mut e = 0.0;
    for i in 0..bs.len() {
        let b = bs[i];
        e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for j in i + 1..bs.len() {
            let c = bs[j];
            let (dx, dy, dz) = (b.x - c.x, b.y - c.y, b.z - c.z);
            e -= b.mass * c.mass / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    e
}
fn advance(bs: &mut [Body], dt: f64) {
    let n = bs.len();
    for i in 0..n {
        for j in i + 1..n {
            let (b, c) = (bs[i], bs[j]);
            let (dx, dy, dz) = (b.x - c.x, b.y - c.y, b.z - c.z);
            let d2 = dx * dx + dy * dy + dz * dz;
            let mag = dt / (d2 * d2.sqrt());
            let (bm, cm) = (b.mass * mag, c.mass * mag);
            bs[i].vx = b.vx - dx * cm; bs[i].vy = b.vy - dy * cm; bs[i].vz = b.vz - dz * cm;
            bs[j].vx = c.vx + dx * bm; bs[j].vy = c.vy + dy * bm; bs[j].vz = c.vz + dz * bm;
        }
    }
    for b in bs.iter_mut() { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
}
fn main() {
    let mut bs = solar();
    let sm = 4.0 * PI * PI;
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    for b in &bs { px += b.vx * b.mass; py += b.vy * b.mass; pz += b.vz * b.mass; }
    bs[0].vx = 0.0 - px / sm; bs[0].vy = 0.0 - py / sm; bs[0].vz = 0.0 - pz / sm;
    println!("{}", (energy(&bs) * 1e9) as i64);
    for _ in 0..500000 { advance(&mut bs, 0.01); }
    println!("{}", (energy(&bs) * 1e9) as i64);
}
