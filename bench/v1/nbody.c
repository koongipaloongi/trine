#include <stdio.h>
#include <math.h>
typedef struct { double x, y, z, vx, vy, vz, mass; } Body;
#define PI 3.141592653589793
static double energy(Body *bs, int n) {
    double e = 0.0;
    for (int i = 0; i < n; i++) {
        Body b = bs[i];
        e = e + 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for (int j = i + 1; j < n; j++) { Body c = bs[j]; double dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z; e = e - b.mass * c.mass / sqrt(dx * dx + dy * dy + dz * dz); }
    }
    return e;
}
static void advance(Body *bs, int n, double dt) {
    for (int i = 0; i < n; i++) for (int j = i + 1; j < n; j++) {
        Body b = bs[i], c = bs[j];
        double dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z, d2 = dx * dx + dy * dy + dz * dz, mag = dt / (d2 * sqrt(d2));
        double bm = b.mass * mag, cm = c.mass * mag;
        bs[i].vx = b.vx - dx * cm; bs[i].vy = b.vy - dy * cm; bs[i].vz = b.vz - dz * cm;
        bs[j].vx = c.vx + dx * bm; bs[j].vy = c.vy + dy * bm; bs[j].vz = c.vz + dz * bm;
    }
    for (int k = 0; k < n; k++) { bs[k].x = bs[k].x + dt * bs[k].vx; bs[k].y = bs[k].y + dt * bs[k].vy; bs[k].z = bs[k].z + dt * bs[k].vz; }
}
int main(void) {
    double sm = 4.0 * PI * PI, dp = 365.24;
    Body bs[5] = {
        {0, 0, 0, 0, 0, 0, sm},
        {4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694 * dp, 0.00769901118419740425 * dp, -0.0000690460016972063023 * dp, 0.000954791938424326609 * sm},
        {8.34336671824457987, 4.12479856412430479, -0.403523417114321381, -0.00276742510726862411 * dp, 0.00499852801234917238 * dp, 0.0000230417297573763929 * dp, 0.000285885980666130812 * sm},
        {12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618 * dp, 0.00237847173959480950 * dp, -0.0000296589568540237556 * dp, 0.0000436624404335156298 * sm},
        {15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322 * dp, 0.00162824170038242295 * dp, -0.0000951592254519715870 * dp, 0.0000515138902046611451 * sm}};
    double px = 0, py = 0, pz = 0;
    for (int i = 0; i < 5; i++) { px = px + bs[i].vx * bs[i].mass; py = py + bs[i].vy * bs[i].mass; pz = pz + bs[i].vz * bs[i].mass; }
    bs[0].vx = 0.0 - px / sm; bs[0].vy = 0.0 - py / sm; bs[0].vz = 0.0 - pz / sm;
    printf("%lld\n", (long long)(energy(bs, 5) * 1e9));
    for (int s = 0; s < 500000; s++) advance(bs, 5, 0.01);
    printf("%lld\n", (long long)(energy(bs, 5) * 1e9));
    return 0;
}
