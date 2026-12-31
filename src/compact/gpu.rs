//! Single-threaded Vulkan compute queue. One in-flight command buffer, one
//! bounded staging area. A fence guards every reuse and destruction.
//! Device-local memory only for weights, activations and history.
use ash::{vk, Device, Entry, Instance};
use std::{collections::HashMap, path::PathBuf, ptr};
pub type R<T> = Result<T, Box<dyn std::error::Error>>;
struct Buf {
    handle: vk::Buffer,
    mem: vk::DeviceMemory,
    size: u64,
}
impl Default for Buf {
    fn default() -> Self {
        Self {
            handle: vk::Buffer::null(),
            mem: vk::DeviceMemory::null(),
            size: 0,
        }
    }
}
pub struct Compute {
    _entry: Entry,
    instance: Instance,
    device: Device,
    queue: vk::Queue,
    kinds: vk::PhysicalDeviceMemoryProperties,
    bufs: [Buf; 4],
    mapped: *mut u8,
    desc: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    pipelines: HashMap<String, vk::Pipeline>,
    cmds: vk::CommandPool,
    list: vk::CommandBuffer,
    ready: vk::Fence,
}
const IO_BYTES: u64 = 4 * 1024 * 1024;
impl Compute {
    pub fn new(sizes: [u64; 3]) -> R<Self> {
        unsafe {
            let root = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Windows")?);
            let entry = Entry::load_from(root.join("System32/vulkan-1.dll"))
                .map_err(|_| "显卡驱动未提供 Vulkan 支持")?;
            if entry.try_enumerate_instance_version()?.unwrap_or(0) < vk::API_VERSION_1_3 {
                return Err("显卡驱动需要支持 Vulkan 1.3".into());
            }
            let info = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
            let inst = entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&info),
                None,
            )?;
            let result = (|| -> R<_> {
                for pd in inst.enumerate_physical_devices()? {
                    let p = inst.get_physical_device_properties(pd);
                    if p.vendor_id != 0x10de
                        || p.api_version < vk::API_VERSION_1_3
                        || p.limits.max_compute_work_group_invocations < 512
                        || p.limits.max_compute_work_group_size[0] < 512
                        || p.limits.max_compute_shared_memory_size < 32 * (4 + 32 * 8)
                    {
                        continue;
                    }
                    let Some(i) = inst
                        .get_physical_device_queue_family_properties(pd)
                        .iter()
                        .position(|v| v.queue_flags.contains(vk::QueueFlags::COMPUTE))
                    else {
                        continue;
                    };
                    let mut sub = vk::PhysicalDeviceSubgroupProperties::default();
                    inst.get_physical_device_properties2(
                        pd,
                        &mut vk::PhysicalDeviceProperties2::default().push_next(&mut sub),
                    );
                    if sub.subgroup_size != 32
                        || !sub.supported_operations.contains(
                            vk::SubgroupFeatureFlags::ARITHMETIC
                                | vk::SubgroupFeatureFlags::SHUFFLE,
                        )
                    {
                        continue;
                    }
                    if sizes
                        .iter()
                        .any(|n| *n > p.limits.max_storage_buffer_range as u64)
                    {
                        continue;
                    }
                    let exts = inst.enumerate_device_extension_properties(pd)?;
                    if !exts.iter().any(|v| {
                        v.extension_name_as_c_str() == Ok(ash::khr::cooperative_matrix::NAME)
                    }) {
                        continue;
                    }
                    let props = ash::khr::cooperative_matrix::Instance::new(&entry, &inst);
                    let fun = props
                        .fp()
                        .get_physical_device_cooperative_matrix_properties_khr;
                    let mut n = 0u32;
                    fun(pd, &mut n, ptr::null_mut()).result()?;
                    let mut table = vec![vk::CooperativeMatrixPropertiesKHR::default(); n as usize];
                    fun(pd, &mut n, table.as_mut_ptr()).result()?;
                    // A 16x16 cooperative multiply with FP32 accumulation is required.
                    if !table.iter().any(|v| {
                        v.m_size == 16
                            && v.n_size == 16
                            && v.k_size == 16
                            && v.a_type == vk::ComponentTypeKHR::FLOAT16
                            && v.b_type == vk::ComponentTypeKHR::FLOAT16
                            && v.c_type == vk::ComponentTypeKHR::FLOAT32
                            && v.result_type == vk::ComponentTypeKHR::FLOAT32
                            && v.scope == vk::ScopeKHR::SUBGROUP
                    }) {
                        continue;
                    }
                    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
                    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
                    let mut coop = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
                    inst.get_physical_device_features2(
                        pd,
                        &mut vk::PhysicalDeviceFeatures2::default()
                            .push_next(&mut f13)
                            .push_next(&mut f12)
                            .push_next(&mut coop),
                    );
                    if f13.maintenance4 == 0
                        || f13.shader_integer_dot_product == 0
                        || f12.shader_float16 == 0
                        || coop.cooperative_matrix == 0
                    {
                        continue;
                    }
                    let mut x13 = vk::PhysicalDeviceVulkan13Features::default()
                        .shader_integer_dot_product(true)
                        .maintenance4(true);
                    let mut x12 =
                        vk::PhysicalDeviceVulkan12Features::default().shader_float16(true);
                    let prio = [0.15f32];
                    let cfg = [vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(i as u32)
                        .queue_priorities(&prio)];
                    let mut coop = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default()
                        .cooperative_matrix(true);
                    let names = [ash::khr::cooperative_matrix::NAME.as_ptr()];
                    let dev = inst.create_device(
                        pd,
                        &vk::DeviceCreateInfo::default()
                            .enabled_extension_names(&names)
                            .push_next(&mut coop)
                            .queue_create_infos(&cfg)
                            .push_next(&mut x13)
                            .push_next(&mut x12),
                        None,
                    )?;
                    return Ok((
                        dev,
                        inst.get_physical_device_memory_properties(pd),
                        i as u32,
                    ));
                }
                Err("未找到兼容的 NVIDIA 显卡，请更新驱动或在设置中选择其他翻译方式。".into())
            })();
            let (device, kinds, q) = match result {
                Ok(ok) => ok,
                Err(e) => {
                    inst.destroy_instance(None);
                    return Err(e);
                }
            };
            let queue = device.get_device_queue(q, 0);
            let mut s = Self {
                _entry: entry,
                instance: inst,
                device,
                queue,
                kinds,
                bufs: Default::default(),
                mapped: ptr::null_mut(),
                desc: Default::default(),
                pool: Default::default(),
                set: Default::default(),
                layout: Default::default(),
                pipelines: HashMap::new(),
                cmds: Default::default(),
                list: Default::default(),
                ready: Default::default(),
            };
            s.setup(sizes, q)?;
            Ok(s)
        }
    }
    unsafe fn setup(&mut self, sizes: [u64; 3], q: u32) -> R<()> {
        let d = &self.device;
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        for (j, b) in self.bufs.iter_mut().enumerate() {
            b.size = if j < 3 { sizes[j] } else { IO_BYTES };
            let usage = vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::TRANSFER_SRC
                | vk::BufferUsageFlags::TRANSFER_DST;
            b.handle = d.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(b.size)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?;
            let req = d.get_buffer_memory_requirements(b.handle);
            let kind = if j == 3 {
                flags
            } else {
                vk::MemoryPropertyFlags::DEVICE_LOCAL
            };
            let i = (0..self.kinds.memory_type_count)
                .filter(|&i| {
                    req.memory_type_bits & (1 << i) != 0
                        && self.kinds.memory_types[i as usize]
                            .property_flags
                            .contains(kind)
                })
                .max_by_key(|&i| {
                    let k = self.kinds.memory_types[i as usize].property_flags;
                    if j == 3 {
                        k.contains(vk::MemoryPropertyFlags::HOST_CACHED)
                    } else {
                        !k.contains(flags)
                    }
                })
                .ok_or("buffer type")?;
            b.mem = d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(i),
                None,
            )?;
            d.bind_buffer_memory(b.handle, b.mem, 0)?;
        }
        self.mapped =
            d.map_memory(self.bufs[3].mem, 0, IO_BYTES, vk::MemoryMapFlags::empty())? as *mut u8;
        let stage = vk::ShaderStageFlags::COMPUTE;
        let ty = vk::DescriptorType::STORAGE_BUFFER;
        let bind = (0..4)
            .map(|j| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(j)
                    .descriptor_count(1)
                    .descriptor_type(ty)
                    .stage_flags(stage)
            })
            .collect::<Vec<_>>();
        self.desc = d.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bind),
            None,
        )?;
        let ps = [vk::DescriptorPoolSize {
            ty,
            descriptor_count: 4,
        }];
        self.pool = d.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&ps),
            None,
        )?;
        let sets = [self.desc];
        self.set = d.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(self.pool)
                .set_layouts(&sets),
        )?[0];
        for (j, b) in self.bufs.iter().enumerate() {
            let bi = [vk::DescriptorBufferInfo::default()
                .buffer(b.handle)
                .range(b.size)];
            let write = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(j as u32)
                .descriptor_type(ty)
                .buffer_info(&bi);
            d.update_descriptor_sets(&[write], &[]);
        }
        let ranges = [vk::PushConstantRange::default().size(64).stage_flags(stage)];
        self.layout = d.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&sets)
                .push_constant_ranges(&ranges),
            None,
        )?;
        self.cmds = d.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(q)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        self.list = d.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(self.cmds)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1),
        )?[0];
        self.ready = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
        Ok(())
    }
    pub fn capacity(&mut self, bytes: u64) -> R<()> {
        let index = 2;
        if self.bufs[index].size == bytes {
            return Ok(());
        }
        unsafe {
            let d = &self.device;
            d.reset_command_pool(self.cmds, vk::CommandPoolResetFlags::RELEASE_RESOURCES)?;
            let b = &mut self.bufs[index];
            d.destroy_buffer(b.handle, None);
            d.free_memory(b.mem, None);
            *b = Buf::default();
            b.handle = d.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(bytes)
                    .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?;
            let req = d.get_buffer_memory_requirements(b.handle);
            let i = (0..self.kinds.memory_type_count)
                .find(|&i| {
                    req.memory_type_bits & (1 << i) != 0
                        && self.kinds.memory_types[i as usize]
                            .property_flags
                            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                })
                .ok_or("KV memory")?;
            b.mem = d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(i),
                None,
            )?;
            d.bind_buffer_memory(b.handle, b.mem, 0)?;
            b.size = bytes;
            let bi = [vk::DescriptorBufferInfo::default()
                .buffer(b.handle)
                .range(bytes)];
            let write = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(index as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&bi);
            d.update_descriptor_sets(&[write], &[]);
        }
        Ok(())
    }
    pub fn pipeline(&mut self, name: &str, spv: &[u8]) -> R<()> {
        unsafe {
            let d = &self.device;
            let code = ash::util::read_spv(&mut std::io::Cursor::new(spv))?;
            let module =
                d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(c"main");
            let made = d.create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .stage(stage)
                    .layout(self.layout)],
                None,
            );
            d.destroy_shader_module(module, None);
            let pipe = made.map_err(|(_, e)| e)?[0];
            if let Some(p) = self.pipelines.insert(name.to_owned(), pipe) {
                d.destroy_pipeline(p, None)
            }
        }
        Ok(())
    }
    // Cooperative matrix element ordering is implementation-defined.
    // Check the full mapping used by fast.comp. Reject mismatches before
    // uploading any model data rather than returning plausible garbage.
    pub fn check_layout(&mut self) -> R<()> {
        self.host()[..4096].fill(255);
        self.start()?;
        self.invoke("mapper", [1, 1, 1], &[0]);
        self.flush()?;
        let bytes = self.host();
        for lane in 0..32 {
            for operand in 0..3 {
                for j in 0..8 {
                    let y = lane / 4 + 8 * (j / 4);
                    let x = (lane % 4) * 2 + 8 * (j / 2 % 2) + j % 2;
                    let expected = if operand == 1 { x * 16 + y } else { y * 16 + x };
                    let at = (lane * 32 + operand * 8 + j) * 4;
                    if u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) != expected as u32
                    {
                        return Err("显卡计算布局不兼容，请在设置中选择其他翻译方式。".into());
                    }
                }
            }
        }
        Ok(())
    }
    pub fn start(&self) -> R<()> {
        self.begin(false)
    }
    pub fn begin(&self, reusable: bool) -> R<()> {
        unsafe {
            self.device.begin_command_buffer(
                self.list,
                &vk::CommandBufferBeginInfo::default().flags(if reusable {
                    vk::CommandBufferUsageFlags::empty()
                } else {
                    vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
                }),
            )?;
            self.device.cmd_bind_descriptor_sets(
                self.list,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[self.set],
                &[],
            );
        }
        Ok(())
    }
    fn finish(&self, upload: bool) -> R<()> {
        unsafe {
            let d = &self.device;
            // Normal inference writes readback and KV. An upload can also
            // contain unmodified norm tensors copied by the transfer stage.
            let mut stage = vk::PipelineStageFlags::COMPUTE_SHADER;
            let mut writes = vk::AccessFlags::SHADER_WRITE;
            if upload {
                stage |= vk::PipelineStageFlags::TRANSFER;
                writes |= vk::AccessFlags::TRANSFER_WRITE;
            }
            d.cmd_pipeline_barrier(
                self.list,
                stage,
                vk::PipelineStageFlags::HOST | vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(writes)
                    .dst_access_mask(
                        vk::AccessFlags::HOST_READ
                            | vk::AccessFlags::SHADER_READ
                            | vk::AccessFlags::SHADER_WRITE,
                    )],
                &[],
                &[],
            );
            d.end_command_buffer(self.list)?;
        }
        Ok(())
    }
    pub fn flush(&self) -> R<()> {
        self.finish(false)?;
        self.submit()
    }
    // These uploads only READ staging. Hash the original bytes, in file
    // order, while the queue processes them. Even a hash error must wait
    // for the fence before the staging buffer can be reused or unmapped.
    pub fn upload(&self, bytes: usize, hash: &mut super::hash::Check) -> R<()> {
        assert!(bytes <= IO_BYTES as usize);
        self.finish(true)?;
        self.enqueue()?;
        let data = unsafe { std::slice::from_raw_parts(self.mapped, bytes) };
        let result = hash.add(data);
        self.wait()?;
        result
    }
    // The previous submission has completed before the caller can change
    // host-visible token ids, slot paths or the command list.
    pub fn submit(&self) -> R<()> {
        self.enqueue()?;
        self.wait()
    }
    fn enqueue(&self) -> R<()> {
        unsafe {
            let d = &self.device;
            d.reset_fences(&[self.ready])?;
            d.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&[self.list])],
                self.ready,
            )?;
        }
        Ok(())
    }
    fn wait(&self) -> R<()> {
        unsafe {
            self.device
                .wait_for_fences(&[self.ready], true, 5_000_000_000)?;
        }
        Ok(())
    }
    pub fn sync(&self) {
        unsafe {
            let s = vk::PipelineStageFlags::COMPUTE_SHADER;
            let mem = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE);
            self.device.cmd_pipeline_barrier(
                self.list,
                s,
                s,
                vk::DependencyFlags::empty(),
                &[mem],
                &[],
                &[],
            );
        }
    }
    pub fn invoke(&self, key: &str, dim: [u32; 3], args: &[u32]) {
        unsafe {
            let d = &self.device;
            d.cmd_bind_pipeline(
                self.list,
                vk::PipelineBindPoint::COMPUTE,
                self.pipelines[key],
            );
            assert!(args.len() <= 16);
            let raw = std::slice::from_raw_parts(args.as_ptr().cast::<u8>(), args.len() * 4);
            d.cmd_push_constants(
                self.list,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                raw,
            );
            d.cmd_dispatch(self.list, dim[0], dim[1], dim[2]);
        }
    }
    pub fn host(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.mapped, IO_BYTES as usize) }
    }
    pub fn copy_weights(&self, from: u64, to: u64, count: u64) {
        assert!(from + count <= IO_BYTES && to + count <= self.bufs[0].size);
        assert_eq!((from | to | count) % 4, 0);
        unsafe {
            let region = [vk::BufferCopy::default()
                .src_offset(from)
                .size(count)
                .dst_offset(to)];
            self.device.cmd_copy_buffer(
                self.list,
                self.bufs[3].handle,
                self.bufs[0].handle,
                &region,
            );
        }
    }
}
impl Drop for Compute {
    fn drop(&mut self) {
        unsafe {
            let d = &self.device;
            let _ = d.device_wait_idle();
            if !self.mapped.is_null() {
                d.unmap_memory(self.bufs[3].mem);
            }
            d.destroy_command_pool(self.cmds, None);
            d.destroy_fence(self.ready, None);
            for &p in self.pipelines.values() {
                d.destroy_pipeline(p, None)
            }
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.desc, None);
            for b in &self.bufs {
                d.destroy_buffer(b.handle, None);
                d.free_memory(b.mem, None)
            }
            d.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
