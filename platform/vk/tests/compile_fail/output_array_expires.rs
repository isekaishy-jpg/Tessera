use tessera_vk::vk;

fn main() {
    let info;
    {
        let mut rows: [vk::LatencyTimingsFrameReportNV<'static>; 1] = [Default::default()];
        info = vk::GetLatencyMarkerInfoNV::default().timings(&mut rows);
    }
    std::hint::black_box(info);
}
