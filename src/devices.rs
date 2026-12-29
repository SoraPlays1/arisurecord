//! Finds capture cards and sound inputs, and works out which ones belong together.

use serde::{Deserialize, Serialize};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_Interface_PropertyW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_InstanceId, DEVPROPTYPE,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MFCreateAttributes,
    MFEnumDeviceSources,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR, Result};

/// Identifies one physical device, shared by its picture and sound halves.
type Container = u128;

/// A device Windows sees as a camera. Capture cards are among them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub link: String,
    pub container: Option<Container>,
}

/// A sound input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sound {
    pub name: String,
    pub id: String,
    pub container: Option<Container>,
    /// Whether it is connected by Bluetooth. Such a headset plays everything in telephone quality for
    /// as long as its microphone is in use.
    pub bluetooth: bool,
}

/// How a chosen card is remembered between runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCard {
    pub name: String,
    pub link: String,
}

impl From<&Card> for SavedCard {
    fn from(card: &Card) -> Self {
        Self { name: card.name.clone(), link: card.link.clone() }
    }
}

/// Which sound input to use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoundChoice {
    /// For the game the one built into the card, and for the voice the one Windows uses.
    #[default]
    Auto,
    Input {
        name: String,
        id: String,
    },
}

/// Finds the remembered card.
///
/// Moving a card to another USB port changes its link, and can even change its name
/// ("USB2 Video" becomes "USB3 Video"), so the maker's hardware ID is checked before the name.
pub fn find_saved<'a>(saved: &SavedCard, cards: &'a [Card]) -> Option<&'a Card> {
    let id = hardware_id(&saved.link);
    cards
        .iter()
        .find(|c| c.link.eq_ignore_ascii_case(&saved.link))
        .or_else(|| cards.iter().find(|c| id.is_some() && hardware_id(&c.link) == id))
        .or_else(|| cards.iter().find(|c| c.name == saved.name))
}

/// Picks a card on first run, or nothing if it is not clear which device is a capture card.
///
/// It never picks something that may be a webcam: turning one on unasked would be a nasty surprise.
pub fn guess_card<'a>(cards: &'a [Card], sounds: &[Sound]) -> Option<&'a Card> {
    const CARD_WORDS: [&str; 13] = [
        "capture",
        "hdmi",
        "usb video",
        "usb2 video",
        "usb3 video",
        "cam link",
        "game",
        "elgato",
        "avermedia",
        "live gamer",
        "magewell",
        "hd60",
        "4k60",
    ];
    const NOT_CARD_WORDS: [&str; 6] =
        ["webcam", "facecam", "virtual", "obs", "usb video device", "integrated"];
    cards
        .iter()
        .filter(|card| {
            let name = card.name.to_lowercase();
            CARD_WORDS.iter().any(|w| name.contains(w))
                && !NOT_CARD_WORDS.iter().any(|w| name.contains(w))
        })
        .max_by_key(|card| built_in_sound(card, sounds).is_some())
}

/// The sound input that is part of the same physical device as the card.
pub fn built_in_sound<'a>(card: &Card, sounds: &'a [Sound]) -> Option<&'a Sound> {
    let container = card.container?;
    sounds.iter().find(|s| s.container == Some(container))
}

/// The sound input to play for this card, if it is plugged in.
pub fn find_sound<'a>(
    choice: &SoundChoice,
    card: Option<&Card>,
    sounds: &'a [Sound],
) -> Option<&'a Sound> {
    match choice {
        SoundChoice::Auto => built_in_sound(card?, sounds),
        SoundChoice::Input { name, id } => find_input(name, id, sounds),
    }
}

/// The microphone to use, if it is plugged in. `preferred` are the inputs that Windows itself uses.
///
/// Windows may well use the card for recording. The game would then be heard twice.
pub fn find_microphone<'a>(
    choice: &SoundChoice,
    preferred: &[String],
    card: Option<&Card>,
    game: Option<&Sound>,
    sounds: &'a [Sound],
) -> Option<&'a Sound> {
    if let SoundChoice::Input { name, id } = choice {
        return find_input(name, id, sounds);
    }
    let of_card = card.and_then(|card| card.container);
    let mut others = sounds
        .iter()
        .filter(|sound| of_card.is_none() || sound.container != of_card)
        .filter(|sound| game.is_none_or(|game| game.id != sound.id));
    let usual = preferred.iter().find_map(|id| others.clone().find(|sound| sound.id == *id));
    // Without one, only a single input is beyond doubt. Another one may be anything.
    usual.or_else(|| others.next().filter(|_| others.next().is_none()))
}

fn find_input<'a>(name: &str, id: &str, sounds: &'a [Sound]) -> Option<&'a Sound> {
    sounds.iter().find(|s| s.id == id).or_else(|| sounds.iter().find(|s| s.name == name))
}

/// The `vid_xxxx&pid_xxxx` part of a device link.
fn hardware_id(link: &str) -> Option<String> {
    let link = link.to_ascii_lowercase();
    let start = link.find("vid_")?;
    link.get(start..start + "vid_0000&pid_0000".len())
        .filter(|id| id[8..].starts_with("&pid_"))
        .map(str::to_owned)
}

/// Lists cards. Media Foundation must be started.
pub fn list_cards() -> Result<Vec<Card>> {
    unsafe {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.unwrap();
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;

        let mut found: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0;
        MFEnumDeviceSources(&attributes, &mut found, &mut count)?;
        let mut cards = Vec::new();
        for i in 0..count as usize {
            let Some(device) = std::ptr::read(found.add(i)) else { continue };
            let name = read_string(&device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
            let link =
                read_string(&device, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
            if let (Ok(name), Ok(link)) = (name, link) {
                let container = card_container(&link);
                cards.push(Card { name, link, container });
            }
        }
        CoTaskMemFree(Some(found.cast()));
        Ok(cards)
    }
}

/// Lists sound inputs. COM must be started.
pub fn list_sounds() -> Result<Vec<Sound>> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let inputs = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut sounds = Vec::new();
        for i in 0..inputs.GetCount()? {
            let device = inputs.Item(i)?;
            let id = endpoint_id(&device)?;
            let name = endpoint_name(&device).unwrap_or_else(|_| "Unnamed sound input".into());
            let container = sound_container(&id);
            let bus = endpoint_text(&device, &PKEY_Device_EnumeratorName).unwrap_or_default();
            sounds.push(Sound { name, id, container, bluetooth: is_bluetooth(&bus) });
        }
        Ok(sounds)
    }
}

pub fn endpoint_id(device: &IMMDevice) -> Result<String> {
    unsafe { Ok(take_string(device.GetId()?)) }
}

pub fn endpoint_name(device: &IMMDevice) -> Result<String> {
    endpoint_text(device, &PKEY_Device_FriendlyName)
}

fn endpoint_text(device: &IMMDevice, key: &PROPERTYKEY) -> Result<String> {
    unsafe {
        let mut value = device.OpenPropertyStore(STGM_READ)?.GetValue(key)?;
        let text = PropVariantToStringAlloc(&value).map(|text| take_string(text));
        let _ = PropVariantClear(&mut value);
        text
    }
}

/// `bus` is what Windows calls the way a device is connected, such as USB, or BTHHFENUM for the
/// microphone of a Bluetooth headset.
fn is_bluetooth(bus: &str) -> bool {
    bus.to_ascii_uppercase().starts_with("BTH")
}

/// Copies a string Windows allocated, then frees it.
unsafe fn take_string(text: PWSTR) -> String {
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

fn read_string(attributes: &IMFAttributes, key: &GUID) -> Result<String> {
    unsafe {
        let mut text = PWSTR::null();
        let mut length = 0;
        attributes.GetAllocatedString(key, &mut text, &mut length)?;
        Ok(take_string(text))
    }
}

fn card_container(link: &str) -> Option<Container> {
    unsafe {
        let link = HSTRING::from(link);
        let mut kind = DEVPROPTYPE::default();
        let mut instance = [0u16; 512];
        let mut size = size_of_val(&instance) as u32;
        let result = CM_Get_Device_Interface_PropertyW(
            PCWSTR(link.as_ptr()),
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            Some(instance.as_mut_ptr().cast()),
            &mut size,
            0,
        );
        if result != CR_SUCCESS {
            return None;
        }
        node_container(PCWSTR(instance.as_ptr()))
    }
}

fn sound_container(endpoint_id: &str) -> Option<Container> {
    let node = HSTRING::from(format!("SWD\\MMDEVAPI\\{endpoint_id}"));
    unsafe { node_container(PCWSTR(node.as_ptr())) }
}

unsafe fn node_container(instance: PCWSTR) -> Option<Container> {
    /// Windows gives this to devices that belong to the PC itself, so it matches nothing useful.
    const THIS_PC: Container = 0x00000000_0000_0000_ffff_ffffffffffff;
    unsafe {
        let mut node = 0;
        if CM_Locate_DevNodeW(&mut node, instance, CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return None;
        }
        let mut kind = DEVPROPTYPE::default();
        let mut container = GUID::zeroed();
        let mut size = size_of::<GUID>() as u32;
        let result = CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_ContainerId,
            &mut kind,
            Some((&raw mut container).cast()),
            &mut size,
            0,
        );
        let container = container.to_u128();
        (result == CR_SUCCESS && container != 0 && container != THIS_PC).then_some(container)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_is_recognised() {
        assert!(["BTHHFENUM", "BthLEEnum"].into_iter().all(is_bluetooth));
        assert!(!["USB", "HDAUDIO", "SWD", ""].into_iter().any(is_bluetooth));
    }

    const USB2_PORT: &str = r"\\?\usb#vid_345f&pid_2131&mi_00#6&4f865a1&0&0000#{65e8773d}\global";
    const USB3_PORT: &str = r"\\?\usb#vid_345f&pid_2131&mi_00#6&2751f15c&0&0000#{65e8773d}\global";
    const WEBCAM: &str = r"\\?\usb#vid_2b89&pid_0001&mi_00#6&1&0&0000#{65e8773d}\global";

    fn card(name: &str, link: &str, container: Container) -> Card {
        Card { name: name.into(), link: link.into(), container: Some(container) }
    }

    fn sound(name: &str, id: &str, container: Container) -> Sound {
        Sound { name: name.into(), id: id.into(), container: Some(container), bluetooth: false }
    }

    #[test]
    fn card_is_found_again_after_moving_to_another_port() {
        let saved = SavedCard { name: "USB2 Video".into(), link: USB2_PORT.into() };
        let cards = [card("UGREEN Camera", WEBCAM, 1), card("USB3 Video", USB3_PORT, 2)];
        assert_eq!(find_saved(&saved, &cards), Some(&cards[1]));
    }

    #[test]
    fn missing_card_is_not_replaced_by_the_webcam() {
        let saved = SavedCard { name: "USB3 Video".into(), link: USB3_PORT.into() };
        assert_eq!(find_saved(&saved, &[card("UGREEN Camera", WEBCAM, 1)]), None);
    }

    #[test]
    fn first_run_picks_the_card_not_the_webcam() {
        let cards = [card("UGREEN Camera", WEBCAM, 1), card("USB3 Video", USB3_PORT, 2)];
        assert_eq!(guess_card(&cards, &[]), Some(&cards[1]));
    }

    #[test]
    fn first_run_picks_nothing_when_only_webcams_are_present() {
        let cards = [
            card("UGREEN Camera", WEBCAM, 1),
            card("USB Video Device", WEBCAM, 2),
            card("OBS Virtual Camera", WEBCAM, 3),
            card("Elgato Facecam", WEBCAM, 4),
        ];
        assert_eq!(guess_card(&cards, &[]), None);
    }

    #[test]
    fn auto_sound_comes_from_the_same_physical_device() {
        let sounds = [sound("Mic In", "mic", 7), sound("USB3 Digital Audio", "card", 2)];
        let card = card("USB3 Video", USB3_PORT, 2);
        assert_eq!(find_sound(&SoundChoice::Auto, Some(&card), &sounds), Some(&sounds[1]));
        assert_eq!(find_sound(&SoundChoice::Auto, None, &sounds), None);
    }

    #[test]
    fn game_is_never_taken_for_the_voice() {
        let card = card("USB3 Video", USB3_PORT, 2);
        let mut sounds =
            vec![sound("Digital", "card", 2), sound("Mic", "mic", 7), sound("Mix", "mix", 8)];
        let find =
            |choice: &SoundChoice, preferred: &[&str], game: Option<usize>, sounds: &[Sound]| {
                let preferred: Vec<String> = preferred.iter().map(|id| id.to_string()).collect();
                let game = game.map(|i| &sounds[i]);
                find_microphone(choice, &preferred, Some(&card), game, sounds).map(|s| s.id.clone())
            };
        let auto = SoundChoice::Auto;
        assert_eq!(find(&auto, &["mix", "mic"], None, &sounds).as_deref(), Some("mix"));
        // The first one is the card, and then the first one is what people play the game through.
        assert_eq!(find(&auto, &["card", "mic"], None, &sounds).as_deref(), Some("mic"));
        assert_eq!(find(&auto, &["mix", "mic"], Some(2), &sounds).as_deref(), Some("mic"));
        assert_eq!(find(&auto, &["card"], None, &sounds), None, "either could be right");
        let chosen = SoundChoice::Input { name: "Mix".into(), id: "old".into() };
        assert_eq!(find(&chosen, &["mic"], None, &sounds).as_deref(), Some("mix"));
        sounds.pop();
        assert_eq!(find(&auto, &["card"], None, &sounds).as_deref(), Some("mic"));
        assert_eq!(find(&chosen, &["mic"], None, &sounds), None, "a chosen one is not replaced");
    }

    #[test]
    fn unknown_hardware_never_matches_by_accident() {
        let card = Card { container: None, ..card("Odd card", "sw#thing", 0) };
        let sounds = [Sound { container: None, ..sound("Mic In", "mic", 0) }];
        assert_eq!(built_in_sound(&card, &sounds), None);
        assert_eq!(hardware_id("sw#thing"), None);
        assert_eq!(hardware_id("usb#vid_12"), None);
    }

    #[test]
    fn chosen_sound_is_found_by_name_when_its_id_changed() {
        let choice = SoundChoice::Input { name: "Line In".into(), id: "old".into() };
        let sounds = [sound("Mic In", "mic", 7), sound("Line In", "new", 8)];
        assert_eq!(find_sound(&choice, None, &sounds), Some(&sounds[1]));
    }
}
