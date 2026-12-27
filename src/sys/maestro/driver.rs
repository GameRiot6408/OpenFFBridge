//! Brings HIDMaestro's driver into Windows, once per PC.
//!
//! Windows only takes drivers from someone it trusts. So the driver is signed right here, with a key
//! that is made for this moment and destroyed straight afterwards. Windows is told to trust that
//! key, and because nobody has it any more, nothing else can ever be signed with it.

use std::path::{Path, PathBuf};
use std::{fs, ptr};

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{FILETIME, HANDLE, SYSTEMTIME};
use windows::Win32::Security::Cryptography::Catalog::*;
use windows::Win32::Security::Cryptography::Sip::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::core::{Error, GUID, PCSTR, PCWSTR, PSTR, PWSTR, s, w};

use super::claims::{self, Turn};
use super::shared::Security;
use crate::sys::{Wide, explain, text};

/// Version 2.4.3 as released by its author, unchanged.
const LIBRARY: (&str, &[u8]) = ("HIDMaestro.dll", include_bytes!("../../../vendor/hidmaestro/HIDMaestro.dll"));
const INF: (&str, &[u8]) = ("hidmaestro.inf", include_bytes!("../../../vendor/hidmaestro/hidmaestro.inf"));
const CATALOG: &str = "hidmaestro.cat";
/// Older ones speak another protocol.
const OLDEST_VERSION: u32 = 2;

type Win<T> = windows::core::Result<T>;

const PUBLISHER: &str = "OpenFFBridge (only on this PC)";

pub fn ensure(log: &dyn Fn(String)) -> Result<(), String> {
    if is_installed() { Ok(()) } else { install(log) }
}

fn windows_folder() -> PathBuf {
    let mut buffer = [0; 260];
    // SAFETY: the buffer is as long as a path can be here.
    unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) };
    PathBuf::from(text(&buffer))
}

pub fn is_installed() -> bool {
    let store = windows_folder().join(r"System32\DriverStore\FileRepository");
    let Ok(packages) = fs::read_dir(store) else { return false };
    packages.flatten().any(|package| {
        package.file_name().to_string_lossy().to_lowercase().starts_with("hidmaestro.inf_amd64_")
            && major_version(&package.path().join(INF.0)).is_some_and(|v| v >= OLDEST_VERSION)
    })
}

/// From a line like `DriverVer = 12/24/2026,2.4.3.2031`.
fn major_version(inf: &Path) -> Option<u32> {
    let bytes: Vec<u8> = fs::read(inf).ok()?.into_iter().filter(|b| *b != 0).collect();
    let text = String::from_utf8_lossy(&bytes);
    let line = text.lines().find(|line| line.trim_start().to_lowercase().starts_with("driverver"))?;
    line.split(',').nth(1)?.trim().split('.').next()?.parse().ok()
}

pub fn install(log: &dyn Fn(String)) -> Result<(), String> {
    if !is_x64() {
        return Err("The virtual wheel needs a PC with an Intel or AMD processor. Windows on Arm does not accept \
             its driver."
            .into());
    }
    let _turn = Turn::at_the_driver();
    log("Installing the virtual wheel's driver. This is needed only once.".into());
    let failed = |what: &'static str| explain(what);

    let folder = Folder::create().map_err(failed("Could not make a folder for the driver"))?;
    for (name, bytes) in [LIBRARY, INF] {
        fs::write(folder.0.join(name), bytes).map_err(|e| format!("Could not unpack the driver: {e}"))?;
    }
    let (library, inf, catalog) = (folder.0.join(LIBRARY.0), folder.0.join(INF.0), folder.0.join(CATALOG));
    {
        let signer = Signer::create().map_err(failed("Could not make a key for the driver"))?;
        signer.sign(&library).map_err(failed("Could not sign the driver"))?;
        write_catalog(&catalog, &[&library, &inf]).map_err(failed("Could not list the driver's files"))?;
        signer.sign(&catalog).map_err(failed("Could not sign the driver"))?;
        signer.trust().map_err(failed("Windows did not accept the driver's signature"))?;
    }
    let path = Wide::new(&inf);
    // SAFETY: only reads the package.
    unsafe { SetupCopyOEMInfW(path.ptr(), PCWSTR::null(), SPOST_NONE, SP_COPY_STYLE(0), None, None, None) }
        .map_err(failed("Windows did not accept the virtual wheel's driver"))
}

/// Takes the driver and the trust in it out of Windows again.
pub fn uninstall() -> Result<(), String> {
    if claims::others_running() {
        return Err("Another program is using the virtual controller driver right now. Close it first.".into());
    }
    let mut result = Ok(());
    for inf in fs::read_dir(windows_folder().join("INF")).into_iter().flatten().flatten() {
        let name = inf.file_name();
        let lower = name.to_string_lossy().to_lowercase();
        if !(lower.starts_with("oem") && lower.ends_with(".inf")) {
            continue;
        }
        let bytes: Vec<u8> = fs::read(inf.path()).unwrap_or_default().into_iter().filter(|b| *b != 0).collect();
        if bytes.windows(CATALOG.len()).any(|part| part.eq_ignore_ascii_case(CATALOG.as_bytes())) {
            let name = Wide::new(&name);
            // SAFETY: only names a driver package.
            if !unsafe { SetupUninstallOEMInfW(name.ptr(), SUOI_FORCEDELETE, None) }.as_bool() {
                result = Err(explain("Windows kept the virtual wheel's driver")(Error::from_thread()));
            }
        }
    }
    forget_publisher();
    result
}

fn is_x64() -> bool {
    let (mut process, mut native) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
    // SAFETY: both outlive the call.
    let asked = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) };
    asked.is_err() || native == IMAGE_FILE_MACHINE_AMD64
}

/// A new folder that only administrators can touch, so nobody can swap a file before Windows reads
/// it. It is deleted at the end.
struct Folder(PathBuf);

impl Folder {
    fn create() -> Win<Self> {
        let path = windows_folder().join("Temp").join(format!("OpenFFBridge-{:?}", GUID::new()?));
        let security = Security::new("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")?;
        let name = Wide::new(&path);
        // SAFETY: fails if the folder exists already.
        unsafe { CreateDirectoryW(name.ptr(), Some(&security.attributes()))? };
        Ok(Self(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ------------------------------------------------------------------ Signing

const ENCODING: CERT_QUERY_ENCODING_TYPE = CERT_QUERY_ENCODING_TYPE(X509_ASN_ENCODING.0 | PKCS_7_ASN_ENCODING.0);

/// A key and its certificate. The key is deleted when this goes out of scope.
struct Signer {
    provider: NCRYPT_PROV_HANDLE,
    key: NCRYPT_KEY_HANDLE,
    certificate: *mut CERT_CONTEXT,
}

impl Signer {
    fn create() -> Win<Self> {
        let mut signer = Self { provider: Default::default(), key: Default::default(), certificate: ptr::null_mut() };
        let mut name = wide(&format!("OpenFFBridge-{:?}", GUID::new()?));
        let mut provider = wide("Microsoft Software Key Storage Provider");
        let mut subject = encode_name(&format!("CN={PUBLISHER}"))?;

        // The certificate says: only for signing programs. Both values are fixed DER.
        let mut usage = [0x03, 0x02, 0x07, 0x80];
        let mut purpose = [0x30, 0x0A, 0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];
        let mut extensions = [
            CERT_EXTENSION { pszObjId: oid(s!("2.5.29.15")), fCritical: true.into(), Value: blob(&mut usage) },
            CERT_EXTENSION { pszObjId: oid(s!("2.5.29.37")), fCritical: false.into(), Value: blob(&mut purpose) },
        ];
        let extensions = CERT_EXTENSIONS { cExtension: 2, rgExtension: extensions.as_mut_ptr() };
        let algorithm = CRYPT_ALGORITHM_IDENTIFIER { pszObjId: oid(szOID_RSA_SHA256RSA), ..Default::default() };
        let (yesterday, end) = (date(-1)?, date(20 * 365)?);

        // SAFETY: everything pointed to outlives the calls. `Drop` cleans up whatever was made.
        unsafe {
            NCryptOpenStorageProvider(&mut signer.provider, MS_KEY_STORAGE_PROVIDER, 0)?;
            NCryptCreatePersistedKey(
                signer.provider,
                &mut signer.key,
                BCRYPT_RSA_ALGORITHM,
                PCWSTR(name.as_ptr()),
                CERT_KEY_SPEC(0),
                NCRYPT_MACHINE_KEY_FLAG,
            )?;
            let length = 3072u32.to_le_bytes();
            NCryptSetProperty(NCRYPT_HANDLE(signer.key.0), NCRYPT_LENGTH_PROPERTY, &length, NCRYPT_FLAGS(0))?;
            NCryptFinalizeKey(signer.key, NCRYPT_SILENT_FLAG)?;

            let place = CRYPT_KEY_PROV_INFO {
                pwszContainerName: PWSTR(name.as_mut_ptr()),
                pwszProvName: PWSTR(provider.as_mut_ptr()),
                dwFlags: CRYPT_MACHINE_KEYSET,
                ..Default::default()
            };
            signer.certificate = CertCreateSelfSignCertificate(
                Some(HCRYPTPROV_OR_NCRYPT_KEY_HANDLE(signer.key.0)),
                &blob(&mut subject),
                CERT_CREATE_SELFSIGN_FLAGS(0),
                Some(&place),
                Some(&algorithm),
                Some(&yesterday),
                Some(&end),
                Some(&extensions),
            );
            if signer.certificate.is_null() {
                return Err(Error::from_thread());
            }
        }
        Ok(signer)
    }

    fn sign(&self, file: &Path) -> Win<()> {
        let file = Wide::new(file);
        let mut index = 0;
        let mut info = SIGNER_FILE_INFO {
            cbSize: size_of::<SIGNER_FILE_INFO>() as u32,
            pwszFileName: file.ptr(),
            ..Default::default()
        };
        let subject = SIGNER_SUBJECT_INFO {
            cbSize: size_of::<SIGNER_SUBJECT_INFO>() as u32,
            pdwIndex: &mut index,
            dwSubjectChoice: SIGNER_SUBJECT_FILE,
            Anonymous: SIGNER_SUBJECT_INFO_0 { pSignerFileInfo: &mut info },
        };
        let mut store = SIGNER_CERT_STORE_INFO {
            cbSize: size_of::<SIGNER_CERT_STORE_INFO>() as u32,
            pSigningCert: self.certificate,
            dwCertPolicy: SIGNER_CERT_POLICY_CHAIN,
            ..Default::default()
        };
        let certificate = SIGNER_CERT {
            cbSize: size_of::<SIGNER_CERT>() as u32,
            dwCertChoice: SIGNER_CERT_STORE,
            Anonymous: SIGNER_CERT_0 { pCertStoreInfo: &mut store },
            ..Default::default()
        };
        let mut attributes = SIGNER_ATTR_AUTHCODE {
            cbSize: size_of::<SIGNER_ATTR_AUTHCODE>() as u32,
            fIndividual: true.into(),
            ..Default::default()
        };
        let signature = SIGNER_SIGNATURE_INFO {
            cbSize: size_of::<SIGNER_SIGNATURE_INFO>() as u32,
            algidHash: CALG_SHA_256,
            dwAttrChoice: SIGNER_AUTHCODE_ATTR,
            Anonymous: SIGNER_SIGNATURE_INFO_0 { pAttrAuthcode: &mut attributes },
            ..Default::default()
        };
        let mut context = ptr::null_mut();
        // SAFETY: every structure is of the size it says and outlives the call.
        unsafe {
            SignerSignEx2(
                SIGNER_SIGN_FLAGS(0),
                &subject,
                &certificate,
                &signature,
                None,
                None,
                PCSTR::null(),
                PCWSTR::null(),
                None,
                None,
                &mut context,
                None,
                None,
            )?;
            if !context.is_null() {
                let _ = SignerFreeSignerContext(context);
            }
        }
        Ok(())
    }

    /// Only the certificate is stored, without any way to use its key.
    fn trust(&self) -> Win<()> {
        forget_publisher();
        // SAFETY: the certificate is valid as long as `self`.
        let encoded = unsafe {
            let certificate = &*self.certificate;
            std::slice::from_raw_parts(certificate.pbCertEncoded, certificate.cbCertEncoded as usize)
        };
        for name in STORES {
            let store = Store::open(name)?;
            // SAFETY: the store is open.
            unsafe {
                CertAddEncodedCertificateToStore(
                    Some(store.0),
                    ENCODING,
                    encoded,
                    CERT_STORE_ADD_REPLACE_EXISTING,
                    None,
                )?;
            }
        }
        Ok(())
    }
}

impl Drop for Signer {
    fn drop(&mut self) {
        // SAFETY: each is freed once. Deleting the key also frees its handle.
        unsafe {
            if !self.certificate.is_null() {
                let _ = CertFreeCertificateContext(Some(self.certificate));
            }
            if self.key.0 != 0 && NCryptDeleteKey(self.key, NCRYPT_SILENT_FLAG.0).is_err() {
                let _ = NCryptFreeObject(NCRYPT_HANDLE(self.key.0));
            }
            if self.provider.0 != 0 {
                let _ = NCryptFreeObject(NCRYPT_HANDLE(self.provider.0));
            }
        }
    }
}

const STORES: [PCWSTR; 2] = [w!("Root"), w!("TrustedPublisher")];

/// One of the certificate stores that count for the whole PC.
struct Store(HCERTSTORE);

impl Store {
    fn open(name: PCWSTR) -> Win<Self> {
        // SAFETY: the name is a constant.
        unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                CERT_QUERY_ENCODING_TYPE(0),
                None,
                CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_LOCAL_MACHINE),
                Some(name.as_ptr().cast()),
            )
        }
        .map(Self)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { CertCloseStore(Some(self.0), 0) };
    }
}

/// Removes the trust in every certificate this program ever made here.
fn forget_publisher() {
    let publisher = Wide::new(PUBLISHER);
    for store in STORES.into_iter().filter_map(|name| Store::open(name).ok()) {
        // SAFETY: deleting a certificate frees its context, so the search starts again each time.
        unsafe {
            loop {
                let found = CertFindCertificateInStore(
                    store.0,
                    ENCODING,
                    0,
                    CERT_FIND_SUBJECT_STR_W,
                    Some(publisher.ptr().as_ptr().cast()),
                    None,
                );
                if found.is_null() || CertDeleteCertificateFromStore(found).is_err() {
                    break;
                }
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn oid(id: PCSTR) -> PSTR {
    PSTR(id.0.cast_mut())
}

fn blob(bytes: &mut [u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_mut_ptr() }
}

fn encode_name(name: &str) -> Win<Vec<u8>> {
    let name = Wide::new(name);
    let mut size = 0;
    // SAFETY: first asks for the size, then fills a buffer of that size.
    unsafe {
        CertStrToNameW(ENCODING, name.ptr(), CERT_X500_NAME_STR, None, None, &mut size, None)?;
        let mut encoded = vec![0; size as usize];
        CertStrToNameW(ENCODING, name.ptr(), CERT_X500_NAME_STR, None, Some(encoded.as_mut_ptr()), &mut size, None)?;
        encoded.truncate(size as usize);
        Ok(encoded)
    }
}

/// So many days from now.
fn date(days: i64) -> Win<SYSTEMTIME> {
    // SAFETY: plain values in and out.
    unsafe {
        let now = GetSystemTimeAsFileTime();
        let ticks = (i64::from(now.dwHighDateTime) << 32 | i64::from(now.dwLowDateTime)) + days * 864_000_000_000;
        let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let mut date = SYSTEMTIME::default();
        FileTimeToSystemTime(&time, &mut date)?;
        Ok(date)
    }
}

// ------------------------------------------------------------------ The catalog

/// A catalog is a signed list of a driver's files. This writes what Microsoft's Inf2Cat would.
fn write_catalog(catalog: &Path, files: &[&PathBuf]) -> Win<()> {
    /// Authenticated, and both name and value are text.
    const TEXT: u32 = 0x1001_0001;
    /// How Inf2Cat takes a file's fingerprint.
    const FINGERPRINT: u32 = 0x10 | 0x20 | 0x80 | 0x1_0000;

    let path = Wide::new(catalog);
    let put = |store: HANDLE, name: PCWSTR, value: &str| {
        let mut value = wide(value);
        // SAFETY: the value outlives the call.
        let put =
            unsafe { CryptCATPutCatAttrInfo(store, name, TEXT, value.len() as u32 * 2, value.as_mut_ptr().cast()) };
        if put.is_null() { Err(Error::from_thread()) } else { Ok(()) }
    };

    // SAFETY: the catalog is closed on every way out, and every buffer outlives the call it is for.
    unsafe {
        let store = CryptCATOpen(path.ptr(), CRYPTCAT_OPEN_CREATENEW, 0, CRYPTCAT_VERSION_2, ENCODING.0);
        if store.is_invalid() {
            return Err(Error::from_thread());
        }
        let result = (|| {
            put(store, w!("HWID1"), r"root\hidmaestro")?;
            put(store, w!("OS"), "_v100_X64")?;
            let about = CryptCATStoreFromHandle(store).as_ref().ok_or_else(Error::from_thread)?;
            for file in files {
                let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                let file = Wide::new(file.as_path());
                let mut kind = GUID::default();
                CryptSIPRetrieveSubjectGuidForCatalogFile(file.ptr(), HANDLE::default(), &mut kind)?;
                // SHA-1 for the format's sake, then SHA-256.
                for digest in [s!("1.3.14.3.2.26"), s!("2.16.840.1.101.3.4.2.1")] {
                    let mut subject = SIP_SUBJECTINFO {
                        cbSize: size_of::<SIP_SUBJECTINFO>() as u32,
                        pgSubjectType: &mut kind,
                        pwsFileName: file.ptr(),
                        hProv: about.hProv,
                        DigestAlgorithm: CRYPT_ALGORITHM_IDENTIFIER { pszObjId: oid(digest), ..Default::default() },
                        dwFlags: FINGERPRINT,
                        dwEncodingType: about.dwEncodingType,
                        ..Default::default()
                    };
                    let mut size = 0;
                    CryptSIPCreateIndirectData(&mut subject, &mut size, ptr::null_mut())?;
                    // Aligned for the structure at its start.
                    let mut data = vec![0u64; (size as usize).div_ceil(8)];
                    let data = data.as_mut_ptr().cast::<SIP_INDIRECT_DATA>();
                    CryptSIPCreateIndirectData(&mut subject, &mut size, data)?;
                    let print = &(*data).Digest;
                    let print = std::slice::from_raw_parts(print.pbData, print.cbData as usize);
                    let tag: String = print.iter().map(|b| format!("{b:02X}")).collect();
                    let member = CryptCATPutMemberInfo(
                        store,
                        file.ptr(),
                        Wide::new(&tag).ptr(),
                        &mut kind,
                        subject.dwIntVersion,
                        size,
                        data.cast(),
                    );
                    if member.is_null() {
                        return Err(Error::from_thread());
                    }
                    for (key, value) in [(w!("File"), name.as_str()), (w!("OSAttr"), "2:10.0")] {
                        let mut value = wide(value);
                        let length = value.len() as u32 * 2;
                        let put = CryptCATPutAttrInfo(store, member, key, TEXT, length, value.as_mut_ptr().cast());
                        if put.is_null() {
                            return Err(Error::from_thread());
                        }
                    }
                }
            }
            CryptCATPersistStore(store)
        })();
        let _ = CryptCATClose(store);
        result
    }
}
