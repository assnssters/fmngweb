use std::sync::Arc;

use egui_wgpu::{WgpuConfiguration, WgpuSetupCreateNew, wgpu};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderPreference {
    #[default]
    Auto,
    Cpu,
    Gpu,
}

impl RenderPreference {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "cpu" => Ok(Self::Cpu),
            "gpu" => Ok(Self::Gpu),
            _ => Err("Renderer must be auto, cpu or gpu".into()),
        }
    }
}

pub fn configuration(preference: RenderPreference) -> WgpuConfiguration {
    let mut setup = WgpuSetupCreateNew::default();
    if preference != RenderPreference::Auto {
        setup.native_adapter_selector = Some(Arc::new(move |adapters, surface| {
            adapters
                .iter()
                .filter(|adapter| surface.is_none_or(|s| adapter.is_surface_supported(s)))
                .filter(|adapter| {
                    let cpu = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
                    cpu == (preference == RenderPreference::Cpu)
                })
                .min_by_key(|adapter| match adapter.get_info().device_type {
                    wgpu::DeviceType::DiscreteGpu => 0,
                    wgpu::DeviceType::IntegratedGpu => 1,
                    wgpu::DeviceType::VirtualGpu => 2,
                    _ => 3,
                })
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "No {preference:?} wgpu adapter supports this window. Choose Auto or install a compatible graphics driver."
                    )
                })
        }));
    }
    WgpuConfiguration {
        desired_maximum_frame_latency: Some(1),
        wgpu_setup: setup.into(),
        ..Default::default()
    }
}
