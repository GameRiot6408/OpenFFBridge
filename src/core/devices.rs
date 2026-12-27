use super::config::Device;

/// OpenFFBoard's USB id. Such a wheel is picked as the force feedback target by itself.
pub const OPENFFBOARD: (u16, u16) = (0x1209, 0xFFB0);

/// A controller that is plugged in right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub guid: String,
    pub name: String,
    pub path: Option<String>,
    pub vendor_id: u16,
    pub product_id: u16,
    /// One bit for each axis slot the device really has.
    pub axis_mask: u8,
    pub buttons: usize,
    pub povs: usize,
    pub force_feedback: bool,
}

impl Found {
    fn new_id(&self) -> String {
        match &self.path {
            Some(path) => path.to_uppercase(),
            None => format!("{:04X}:{:04X}:{}:{}", self.vendor_id, self.product_id, self.name, self.guid),
        }
    }
}

/// Pairs remembered devices with plugged-in ones, so a device keeps its settings and assignments
/// in another USB port. The strongest evidence is tried for every device before anything weaker,
/// and each plugged-in device is used once, so two identical boards never end up sharing one.
/// Returns, for each remembered device, which found one it is.
pub fn pair(remembered: &[Device], found: &[Found]) -> Vec<Option<usize>> {
    let mut result = vec![None; remembered.len()];
    let mut taken = vec![false; found.len()];
    let mut pass = |matches: &dyn Fn(&Device, &Found) -> bool| {
        for (want, slot) in remembered.iter().zip(&mut result) {
            if slot.is_none()
                && let Some(i) = found.iter().zip(&taken).position(|(have, used)| !used && matches(want, have))
            {
                taken[i] = true;
                *slot = Some(i);
            }
        }
    };
    pass(&|want, have| want.last_instance_guid.as_deref().is_some_and(|g| g.eq_ignore_ascii_case(&have.guid)));
    pass(&|want, have| same_usb_id(want, have) && same_name(want, have));
    pass(&same_usb_id);
    pass(&|want, have| want.vendor_id.unwrap_or(0) == 0 && same_name(want, have));
    result
}

/// Refreshes the remembered devices from a scan and adds new ones. Returns which found device each
/// remembered one is, and whether anything worth saving changed.
pub fn reconcile(remembered: &mut Vec<Device>, found: &[Found]) -> (Vec<Option<usize>>, bool) {
    let mut pairs = pair(remembered, found);
    let mut changed = false;
    for (device, found_index) in remembered.iter_mut().zip(&pairs) {
        let Some(have) = found_index.map(|i| &found[i]) else { continue };
        let fresh = Device {
            name: have.name.clone(),
            instance_path: have.path.clone().or_else(|| device.instance_path.clone()),
            last_instance_guid: Some(have.guid.clone()),
            vendor_id: Some(have.vendor_id),
            product_id: Some(have.product_id),
            ..device.clone()
        };
        changed |= fresh != *device;
        *device = fresh;
    }

    for (i, have) in found.iter().enumerate() {
        if pairs.contains(&Some(i)) {
            continue;
        }
        let base = have.new_id();
        let mut id = base.clone();
        let mut n = 2;
        while remembered.iter().any(|d| d.stable_id.eq_ignore_ascii_case(&id)) {
            id = format!("{base}#{n}");
            n += 1;
        }
        let is_ffb_target = have.force_feedback
            && (have.vendor_id, have.product_id) == OPENFFBOARD
            && !remembered.iter().any(|d| d.is_ffb_target);
        remembered.push(Device {
            stable_id: id,
            name: have.name.clone(),
            instance_path: have.path.clone(),
            last_instance_guid: Some(have.guid.clone()),
            vendor_id: Some(have.vendor_id),
            product_id: Some(have.product_id),
            enabled: true,
            is_ffb_target,
            hide_with_hid_hide: true,
        });
        pairs.push(Some(i));
        changed = true;
    }
    (pairs, changed)
}

fn same_usb_id(want: &Device, have: &Found) -> bool {
    match (want.vendor_id, want.product_id) {
        (Some(v), Some(p)) => (v, p) != (0, 0) && (v, p) == (have.vendor_id, have.product_id),
        _ => false,
    }
}

fn same_name(want: &Device, have: &Found) -> bool {
    !want.name.is_empty() && want.name.eq_ignore_ascii_case(&have.name)
}

/// `\\?\hid#vid_1209&pid_ffb0#7&1234&0&0000#{4d1e55b2-...}` to `hid\vid_1209&pid_ffb0\7&1234&0&0000`,
/// which is how Windows' device manager and HidHide name the same device.
pub fn instance_id(interface_path: &str) -> Option<String> {
    let path = interface_path.strip_prefix(r"\\?\").unwrap_or(interface_path);
    // Only the last braces are the kind of device. Bluetooth devices have some of their own before that.
    let path = path.rsplit_once("#{").map_or(path, |(id, _)| id);
    let id = path.replace('#', "\\");
    id.contains('\\').then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(guid: &str, name: &str, vid: u16, pid: u16) -> Found {
        Found {
            guid: guid.into(),
            name: name.into(),
            path: Some(format!(r"\\?\hid#vid_{vid:04x}&pid_{pid:04x}#{guid}")),
            vendor_id: vid,
            product_id: pid,
            ..Default::default()
        }
    }

    #[test]
    fn a_device_keeps_its_id_in_another_usb_port() {
        let mut list = Vec::new();
        reconcile(&mut list, &[found("a", "Arduino Micro", 0x2341, 0x8037)]);
        let id = list[0].stable_id.clone();
        let (pairs, changed) = reconcile(&mut list, &[found("b", "Arduino Micro", 0x2341, 0x8037)]);
        assert_eq!((list.len(), &list[0].stable_id, pairs, changed), (1, &id, vec![Some(0)], true));
        assert_eq!(list[0].last_instance_guid.as_deref(), Some("b"));
        let (_, changed) = reconcile(&mut list, &[found("b", "Arduino Micro", 0x2341, 0x8037)]);
        assert!(!changed);
    }

    #[test]
    fn two_identical_boards_stay_two_devices() {
        let boards = [found("a", "Arduino Micro", 0x2341, 0x8037), found("b", "Arduino Micro", 0x2341, 0x8037)];
        let mut list = Vec::new();
        reconcile(&mut list, &boards);
        assert_eq!(list.len(), 2);
        assert_eq!(pair(&list, &[boards[1].clone(), boards[0].clone()]), [Some(1), Some(0)]);
        assert_eq!(pair(&list, &boards[1..]), [None, Some(0)]);
    }

    #[test]
    fn an_openffboard_becomes_the_wheel_by_itself() {
        let mut wheel = found("w", "FFBoard HID", 0x1209, 0xFFB0);
        wheel.force_feedback = true;
        let mut list = Vec::new();
        reconcile(&mut list, &[found("p", "Arduino Micro", 0x2341, 0x8037), wheel]);
        assert_eq!(list.iter().map(|d| d.is_ffb_target).collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn interface_paths_become_instance_ids() {
        assert_eq!(
            instance_id(r"\\?\hid#vid_1209&pid_ffb0&mi_00#7&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}")
                .as_deref(),
            Some(r"hid\vid_1209&pid_ffb0&mi_00\7&1234&0&0000")
        );
        assert_eq!(
            instance_id(
                r"\\?\hid#{00001812-0000-1000-8000-00805f9b34fb}_dev_vid&02e502_pid&bbab_rev&0001_c0ffee#9&1&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
            )
            .as_deref(),
            Some(r"hid\{00001812-0000-1000-8000-00805f9b34fb}_dev_vid&02e502_pid&bbab_rev&0001_c0ffee\9&1&0&0000"),
            "Bluetooth Low Energy"
        );
        assert_eq!(instance_id("nonsense"), None);
    }
}
