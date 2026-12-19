//! UPnP IGD: SSDP, URLs, HTTP framing, the device description scan and
//! SOAP, against hand-built messages in the shapes common IGDs send.

mod common;

use asterism_portmap::upnp::{self, Action, Endpoint, HttpUrl, ServiceType, SoapError, SoapOk};
use asterism_portmap::{FixedStr, OUT_LEN};
use common::*;
use core::net::Ipv4Addr;

const GW: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);

fn ep(path: &str) -> Endpoint {
    Endpoint {
        host: GW,
        port: 5000,
        path: FixedStr::copy_of(path).unwrap(),
    }
}

// ---------------------------------------------------------------- SSDP --

#[test]
fn msearch_is_well_formed() {
    let m = upnp::MSEARCH;
    assert!(m.starts_with("M-SEARCH * HTTP/1.1\r\n"));
    assert!(m.contains("HOST: 239.255.255.250:1900\r\n"));
    assert!(m.contains("MAN: \"ssdp:discover\"\r\n"));
    assert!(m.contains("MX: 2\r\n"));
    assert!(m.contains(&format!("ST: {}\r\n", upnp::SEARCH_TARGET)));
    assert!(m.ends_with("\r\n\r\n"));
    assert_eq!(upnp::SSDP_ADDR.to_string(), "239.255.255.250:1900");
}

#[test]
fn ssdp_reply_location() {
    let r = ssdp_reply("http://192.168.1.1:5000/rootDesc.xml");
    let u = upnp::parse_ssdp_response(r.as_bytes()).unwrap();
    assert_eq!(
        u,
        HttpUrl {
            host: GW,
            port: 5000,
            path: "/rootDesc.xml"
        }
    );
}

#[test]
fn ssdp_reply_headers_case_insensitive_and_lf_only() {
    let r = "HTTP/1.1 200 OK\nst: urn:schemas-upnp-org:service:WANIPConnection:1\nLocation:http://192.168.1.1/igd.xml\n\n";
    let u = upnp::parse_ssdp_response(r.as_bytes()).unwrap();
    assert_eq!(u.port, 80);
    assert_eq!(u.path, "/igd.xml");
}

#[test]
fn ssdp_rejects() {
    use upnp::SsdpError::*;
    let notify = "NOTIFY * HTTP/1.1\r\nLOCATION: http://192.168.1.1/x\r\n\r\n";
    assert_eq!(upnp::parse_ssdp_response(notify.as_bytes()), Err(NotOk));
    let no_loc = "HTTP/1.1 200 OK\r\nST: upnp:rootdevice\r\n\r\n";
    assert_eq!(
        upnp::parse_ssdp_response(no_loc.as_bytes()),
        Err(OtherService)
    );
    let no_loc = "HTTP/1.1 200 OK\r\nEXT:\r\n\r\n";
    assert_eq!(
        upnp::parse_ssdp_response(no_loc.as_bytes()),
        Err(NoLocation)
    );
    let host = ssdp_reply("http://router.lan:5000/rootDesc.xml");
    assert_eq!(
        upnp::parse_ssdp_response(host.as_bytes()),
        Err(BadLocation(upnp::UrlError::HostNotIpv4))
    );
    let https = ssdp_reply("https://192.168.1.1/rootDesc.xml");
    assert_eq!(
        upnp::parse_ssdp_response(https.as_bytes()),
        Err(BadLocation(upnp::UrlError::NotHttp))
    );
    assert_eq!(upnp::parse_ssdp_response(b""), Err(NotOk));
    assert_eq!(
        upnp::parse_ssdp_response(b"HTTP/1.1 404 Not Found\r\n\r\n"),
        Err(NotOk)
    );
}

// ---------------------------------------------------------------- URLs --

#[test]
fn urls() {
    use upnp::UrlError::*;
    let u = upnp::parse_http_url("HTTP://10.0.0.1:49152").unwrap();
    assert_eq!(
        (u.host, u.port, u.path),
        (Ipv4Addr::new(10, 0, 0, 1), 49152, "/")
    );
    assert_eq!(upnp::parse_http_url("ftp://1.2.3.4/"), Err(NotHttp));
    assert_eq!(upnp::parse_http_url("http://1.2.3.4:0/"), Err(BadPort));
    assert_eq!(upnp::parse_http_url("http://1.2.3.4:99999/"), Err(BadPort));
    assert_eq!(upnp::parse_http_url("http://[::1]/"), Err(HostNotIpv4));
    assert_eq!(upnp::parse_http_url("http://1.2.3.4/a b"), Err(BadPath));
    assert_eq!(
        upnp::parse_http_url("http://1.2.3.4/a\r\nX: y"),
        Err(BadPath)
    );
    let long = format!("http://1.2.3.4/{}", "a".repeat(upnp::MAX_PATH));
    assert_eq!(upnp::parse_http_url(&long), Err(BadPath));
}

// ---------------------------------------------------------------- HTTP --

#[test]
fn get_request() {
    let mut buf = [0u8; 256];
    let n = upnp::encode_get(&mut buf, &ep("/rootDesc.xml")).unwrap();
    assert_eq!(
        core::str::from_utf8(&buf[..n]).unwrap(),
        "GET /rootDesc.xml HTTP/1.1\r\nHost: 192.168.1.1:5000\r\nConnection: close\r\n\r\n"
    );
    assert!(upnp::encode_get(&mut [0u8; 10], &ep("/x")).is_err());
}

#[test]
fn http_content_length() {
    let mut r = http("200 OK", "hello");
    r.extend_from_slice(b"trailing junk");
    let p = upnp::parse_http_response(&mut r).unwrap();
    assert_eq!(p.status, 200);
    assert_eq!(p.body, b"hello");
}

#[test]
fn http_chunked_decoded_in_place() {
    for n in [1, 7, 64, 10_000] {
        let mut r = http_chunked("200 OK", DESCRIPTION, n);
        let p = upnp::parse_http_response(&mut r).unwrap();
        assert_eq!(p.body, DESCRIPTION.as_bytes(), "chunk size {n}");
    }
}

#[test]
fn http_cut_short_returns_what_arrived() {
    let mut r = http("200 OK", DESCRIPTION);
    r.truncate(r.len() - 100);
    let p = upnp::parse_http_response(&mut r).unwrap();
    assert_eq!(p.body.len(), DESCRIPTION.len() - 100);
    let mut r = http_chunked("200 OK", DESCRIPTION, 100);
    r.truncate(r.len() - 150);
    let p = upnp::parse_http_response(&mut r).unwrap();
    assert!(DESCRIPTION.as_bytes().starts_with(p.body));
}

#[test]
fn http_rejects() {
    assert_eq!(
        upnp::parse_http_response(&mut b"HTTP/1.1 200 OK\r\nX: y".to_vec()),
        Err(upnp::HttpError::Malformed)
    );
    assert_eq!(
        upnp::parse_http_response(&mut b"garbage\r\n\r\nbody".to_vec()),
        Err(upnp::HttpError::Malformed)
    );
    assert_eq!(
        upnp::parse_http_response(
            &mut b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n".to_vec()
        ),
        Err(upnp::HttpError::BadChunk)
    );
}

// --------------------------------------------------------- description --

#[test]
fn finds_wan_ip_connection() {
    let s = upnp::find_wan_service(DESCRIPTION.as_bytes()).unwrap();
    assert_eq!(s.service, ServiceType::WanIpConnection1);
    assert_eq!(s.control_url, b"/ctl/IPConn");
    assert_eq!(s.url_base, None);
    let loc = upnp::parse_http_url("http://192.168.1.1:5000/rootDesc.xml").unwrap();
    assert_eq!(
        upnp::resolve_control_url(&loc, &s).unwrap(),
        ep("/ctl/IPConn")
    );
}

fn desc_with(services: &[(&str, &str)], url_base: Option<&str>) -> String {
    let mut d =
        String::from("<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\">");
    if let Some(b) = url_base {
        d += &format!("<URLBase>{b}</URLBase>");
    }
    d += "<device><serviceList>";
    for (ty, ctl) in services {
        d += &format!(
            "<service><serviceType>urn:schemas-upnp-org:service:{ty}</serviceType><controlURL>{ctl}</controlURL></service>"
        );
    }
    d + "</serviceList></device></root>"
}

#[test]
fn prefers_ip_v2_then_v1_then_ppp() {
    let d = desc_with(
        &[
            ("WANPPPConnection:1", "/ppp"),
            ("WANIPConnection:1", "/ip1"),
            ("WANIPConnection:2", "/ip2"),
        ],
        None,
    );
    let s = upnp::find_wan_service(d.as_bytes()).unwrap();
    assert_eq!(
        (s.service, s.control_url),
        (ServiceType::WanIpConnection2, &b"/ip2"[..])
    );
    let d = desc_with(&[("WANPPPConnection:1", "/ppp")], None);
    let s = upnp::find_wan_service(d.as_bytes()).unwrap();
    assert_eq!(s.service, ServiceType::WanPppConnection1);
    let d = desc_with(
        &[("WANIPConnection:3", "/x"), ("Layer3Forwarding:1", "/y")],
        None,
    );
    assert_eq!(upnp::find_wan_service(d.as_bytes()), None);
    let d = desc_with(&[("WANIPConnection:1", "")], None);
    assert_eq!(upnp::find_wan_service(d.as_bytes()), None);
}

#[test]
fn prefixed_tags_and_attributes() {
    let d = r#"<ns:root xmlns:ns="urn:schemas-upnp-org:device-1-0"><ns:service a="b">
<ns:serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</ns:serviceType>
<ns:controlURL>/upnp/control/WANIPConn1</ns:controlURL></ns:service></ns:root>"#;
    let s = upnp::find_wan_service(d.as_bytes()).unwrap();
    assert_eq!(s.control_url, b"/upnp/control/WANIPConn1");
}

#[test]
fn control_url_resolution() {
    let loc = upnp::parse_http_url("http://192.168.1.1:5000/desc/root.xml").unwrap();
    type Case<'a> = (
        &'a str,
        Option<&'a str>,
        Result<(u16, &'a str), upnp::UrlError>,
    );
    let cases: &[Case] = &[
        ("/ctl/IPConn", None, Ok((5000, "/ctl/IPConn"))),
        ("ctl/IPConn", None, Ok((5000, "/desc/ctl/IPConn"))),
        (
            "http://192.168.1.1:2869/upnp/ctl",
            None,
            Ok((2869, "/upnp/ctl")),
        ),
        (
            "/ctl",
            Some("http://192.168.1.1:49000/"),
            Ok((49000, "/ctl")),
        ),
        (
            "ctl",
            Some("http://192.168.1.1:49000/base/"),
            Ok((49000, "/base/ctl")),
        ),
        ("/a?x=1&amp;y=2", None, Ok((5000, "/a?x=1&y=2"))),
        ("/a&bogus;", None, Err(upnp::UrlError::BadPath)),
        ("/a b", None, Err(upnp::UrlError::BadPath)),
        (
            "https://192.168.1.1/ctl",
            None,
            Err(upnp::UrlError::NotHttp),
        ),
        (
            "/ctl",
            Some("http://gateway.local/"),
            Err(upnp::UrlError::HostNotIpv4),
        ),
    ];
    for (ctl, base, want) in cases {
        let d = desc_with(&[("WANIPConnection:1", ctl)], *base);
        let s = upnp::find_wan_service(d.as_bytes()).unwrap();
        let got =
            upnp::resolve_control_url(&loc, &s).map(|e| (e.port, e.path.as_str().to_string()));
        let want = want.map(|(p, s)| (p, s.to_string()));
        assert_eq!(got, want, "controlURL {ctl:?} base {base:?}");
    }
    // An absolute URL elsewhere resolves; the mapper refuses its host.
    let d = desc_with(&[("WANIPConnection:1", "http://192.0.2.9/ctl")], None);
    let s = upnp::find_wan_service(d.as_bytes()).unwrap();
    assert_eq!(
        upnp::resolve_control_url(&loc, &s).unwrap().host,
        Ipv4Addr::new(192, 0, 2, 9)
    );
}

// ---------------------------------------------------------------- SOAP --

fn soap(path: &str, svc: ServiceType, a: &Action) -> String {
    let mut buf = [0u8; OUT_LEN];
    let n = upnp::encode_soap(&mut buf, &ep(path), svc, a).unwrap();
    String::from_utf8(buf[..n].to_vec()).unwrap()
}

fn check_content_length(req: &str) {
    let (head, body) = req.split_once("\r\n\r\n").unwrap();
    let cl: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(cl, body.len());
}

#[test]
fn add_port_mapping_request() {
    let a = Action::AddPortMapping {
        external_port: 4569,
        internal_port: 4569,
        internal_client: LAN,
        lease_secs: 7200,
    };
    let r = soap("/ctl/IPConn", ServiceType::WanIpConnection1, &a);
    assert!(r.starts_with("POST /ctl/IPConn HTTP/1.1\r\nHost: 192.168.1.1:5000\r\n"));
    assert!(r.contains(
        "SOAPAction: \"urn:schemas-upnp-org:service:WANIPConnection:1#AddPortMapping\"\r\n"
    ));
    assert!(r.contains("Content-Type: text/xml; charset=\"utf-8\"\r\n"));
    assert!(
        r.contains("<u:AddPortMapping xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">")
    );
    // Arguments in the order the service description lists them.
    assert!(r.contains(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>4569</NewExternalPort>\
<NewProtocol>UDP</NewProtocol><NewInternalPort>4569</NewInternalPort>\
<NewInternalClient>192.168.1.20</NewInternalClient><NewEnabled>1</NewEnabled>\
<NewPortMappingDescription>Asterism node 4569</NewPortMappingDescription>\
<NewLeaseDuration>7200</NewLeaseDuration></u:AddPortMapping>"
    ));
    check_content_length(&r);
}

#[test]
fn delete_and_get_external_requests() {
    let r = soap(
        "/ctl/IPConn",
        ServiceType::WanPppConnection1,
        &Action::DeletePortMapping {
            external_port: 4569,
        },
    );
    assert!(r.contains("#DeletePortMapping\"\r\n"));
    assert!(r.contains(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>4569</NewExternalPort><NewProtocol>UDP</NewProtocol></u:DeletePortMapping>"
    ));
    check_content_length(&r);
    let r = soap(
        "/ctl/IPConn",
        ServiceType::WanIpConnection2,
        &Action::GetExternalIpAddress,
    );
    assert!(r.contains("WANIPConnection:2#GetExternalIPAddress\"\r\n"));
    assert!(r.contains("<u:GetExternalIPAddress xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:2\"></u:GetExternalIPAddress>"));
    check_content_length(&r);
}

#[test]
fn longest_request_fits_out_len() {
    let path = format!("/{}", "p".repeat(upnp::MAX_PATH - 1));
    let a = Action::AddPortMapping {
        external_port: 65535,
        internal_port: 65535,
        internal_client: Ipv4Addr::new(255, 255, 255, 254),
        lease_secs: u32::MAX,
    };
    let mut buf = [0u8; OUT_LEN];
    let e = Endpoint {
        host: Ipv4Addr::new(255, 255, 255, 254),
        port: 65535,
        path: FixedStr::copy_of(&path).unwrap(),
    };
    let n = upnp::encode_soap(&mut buf, &e, ServiceType::WanPppConnection1, &a).unwrap();
    assert!(n < OUT_LEN);
    assert!(upnp::encode_soap(&mut [0u8; 600], &e, ServiceType::WanPppConnection1, &a).is_err());
}

#[test]
fn description_text() {
    assert_eq!(upnp::description(4569).as_str(), "Asterism node 4569");
    assert_eq!(upnp::description(65535).as_str(), "Asterism node 65535");
}

fn parse_soap(raw: Vec<u8>, a: &Action) -> Result<SoapOk, SoapError> {
    let mut raw = raw;
    let r = upnp::parse_http_response(&mut raw).unwrap();
    upnp::parse_soap_response(&r, a)
}

const SVC: &str = "urn:schemas-upnp-org:service:WANIPConnection:1";

#[test]
fn soap_responses() {
    let add = Action::AddPortMapping {
        external_port: 4569,
        internal_port: 4569,
        internal_client: LAN,
        lease_secs: 7200,
    };
    assert_eq!(
        parse_soap(http("200 OK", &soap_ok("AddPortMapping", SVC, "")), &add),
        Ok(SoapOk::Done)
    );
    let ext = soap_ok(
        "GetExternalIPAddress",
        SVC,
        "<NewExternalIPAddress>203.0.113.7</NewExternalIPAddress>",
    );
    assert_eq!(
        parse_soap(
            http_chunked("200 OK", &ext, 33),
            &Action::GetExternalIpAddress
        ),
        Ok(SoapOk::ExternalAddress(Some(Ipv4Addr::new(203, 0, 113, 7))))
    );
    let empty = soap_ok(
        "GetExternalIPAddress",
        SVC,
        "<NewExternalIPAddress></NewExternalIPAddress>",
    );
    assert_eq!(
        parse_soap(http("200 OK", &empty), &Action::GetExternalIpAddress),
        Ok(SoapOk::ExternalAddress(None))
    );
    assert_eq!(
        parse_soap(
            http("200 OK", &soap_ok("X", SVC, "")),
            &Action::GetExternalIpAddress
        ),
        Err(SoapError::Malformed)
    );
    assert_eq!(
        parse_soap(
            http(
                "500 Internal Server Error",
                &soap_fault(718, "ConflictInMappingEntry")
            ),
            &add
        ),
        Err(SoapError::Fault { code: Some(718) })
    );
    assert_eq!(
        parse_soap(
            http(
                "500 Internal Server Error",
                &soap_fault(725, "OnlyPermanentLeasesSupported")
            ),
            &add
        ),
        Err(SoapError::Fault { code: Some(725) })
    );
    assert_eq!(
        parse_soap(
            http("500 Internal Server Error", "<s:Fault></s:Fault>"),
            &add
        ),
        Err(SoapError::Fault { code: None })
    );
    assert_eq!(
        parse_soap(http("401 Unauthorized", ""), &add),
        Err(SoapError::HttpStatus(401))
    );
}
