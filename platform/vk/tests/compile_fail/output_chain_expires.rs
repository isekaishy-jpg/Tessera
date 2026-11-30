use tessera_vk::vk;

fn main() {
    let mut rows;
    let info;
    {
        let mut chain = vk::PhysicalDeviceLayeredApiVulkanPropertiesKHR::default();
        rows = [vk::PhysicalDeviceLayeredApiPropertiesKHR::default().push_next(&mut chain)];
        info = vk::PhysicalDeviceLayeredApiPropertiesListKHR::default().layered_apis(&mut rows);
    }
    std::hint::black_box(info);
}
