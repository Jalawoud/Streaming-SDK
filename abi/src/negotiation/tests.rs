use super::*;

fn call(p: &mut dyn Endpoint, method: &str, input: Value) -> Result<Value> {
    parse(&p.call(method, &json(input)?)?)
}
fn provider(declaration: Value) -> Result<Box<dyn Endpoint>> {
    open(&json(object!({"declaration":declaration}))?, None)
}

#[test]
fn scoped_routes_are_resolved_without_io() -> Result<()> {
    let mut p = provider(object!({"extensions":{"routes":[{
        "operation":"preset","path":"controls/{id}","method":"PUT","scope":"paired","write":true,
        "query":["label"],"max_body":16,"max_reply":32,"content_type":"application/json","requires":"PresetService"
    }]}}))?;
    let call_args = object!({"operation":"preset","write":true,"path":{"id":"dpad"},"query":{"label":"A + B"},"body":"7b7d"});
    assert!(call(&mut *p, "request", object!(["connected", call_args])).is_err());
    let result = call(&mut *p, "request", object!(["paired", call_args]))?;
    assert_eq!(result["body"], object!([123, 125]));
    assert_eq!(result["query"], "label=A%20%2B%20B");
    assert_eq!(result["path"], "controls/dpad");
    assert_eq!(result["requires"], "PresetService");
    assert_eq!(result["max_reply"], 32);
    Ok(())
}

#[test]
fn offer_uses_sdk_arbitration_and_invalidates_stale_answers() -> Result<()> {
    let mut p = provider(
        object!({"extensions":{"transport":{"poll_us":125,"channels":[{
           "offer":"x-test","value":1,"flags":64,"messages":[{"id":21776,"max":72,"send":true,"reliable":false}]
        }]}}}),
    )?;
    let plan = call(&mut *p, "transport", Value::Null)?;
    assert_eq!(plan["poll_us"], 125);
    assert_eq!(plan["requires_transport"], true);
    assert_eq!(plan["needs_worker"], true);
    let offer = object!({"sdp":"a=x-test:1"});
    let result = call(&mut *p, "negotiate", offer.clone())?;
    assert_eq!(result["flags"], 64);
    assert_eq!(result["messages"][0]["key"], 21776);
    assert_eq!(call(&mut *p, "message.belongs", object!([21776, 1]))?, true);
    assert_eq!(
        call(&mut *p, "message.accepts", object!([21776, 72]))?,
        true
    );
    assert_eq!(
        call(&mut *p, "message.accepts", object!([21776, 73]))?,
        false
    );
    assert!(call(&mut *p, "negotiate", object!({})).is_err());
    assert!(call(&mut *p, "message.accepts", object!([21776, 72])).is_err());
    assert_eq!(
        call(
            &mut *p,
            "negotiate",
            object!({"sdp":"a=x-test:1","reserved":[21776]})
        )?["messages"],
        object!([])
    );
    assert_eq!(call(&mut *p, "negotiate", offer)?, result);
    Ok(())
}

#[test]
fn verified_app_and_run_are_bound_to_the_selected_peer() -> Result<()> {
    let mut p = provider(object!({"extensions":{
        "instance":{"source":"Instance","field":"runId","echo":"Confirmed"},"app_uuid":"UUID",
        "start_fields":["Warning"],"parameters":[{"on":"resume","field":"hz"}]
    }}))?;
    let xml = "<root><Instance>r1</Instance><UUID>u7</UUID></root>";
    assert!(call(&mut *p, "verify_selection", object!([true, true])).is_err());
    assert_eq!(call(&mut *p, "app_identity", object!(xml))?, "u7");
    let stamp = call(&mut *p, "run_selection", object!([xml, "pc", 42]))?;
    let invocation = object!({"run":stamp,"values":{"hz":"119.88"}});
    call(&mut *p, "bind", invocation.clone())?;
    assert!(call(&mut *p, "bind", object!({"values":{"hz":"1&appid=2"}})).is_err());
    assert_eq!(call(&mut *p, "invocation", Value::Null)?, invocation);
    assert!(call(&mut *p, "select_run", object!([xml, "pc", 43])).is_err());
    call(&mut *p, "select_run", object!([xml, "pc", 42]))?;
    call(&mut *p, "verify_selection", object!([true, true]))?;
    call(&mut *p, "select_app", object!(xml))?;
    assert!(
        call(
            &mut *p,
            "check_current_run",
            object!("<root><Instance>r2</Instance></root>")
        )
        .is_err()
    );
    call(&mut *p, "check_current_run", object!(xml))?;
    assert_eq!(
        call(&mut *p, "checked_start", object!([xml, true]))?,
        "hz=119.88&appuuid=u7&runId=r1"
    );
    assert!(
        call(
            &mut *p,
            "completed",
            object!(["<root><Confirmed>r2</Confirmed></root>", true])
        )
        .is_err()
    );
    assert_eq!(
        call(
            &mut *p,
            "completed",
            object!([
                "<root><Confirmed>r1</Confirmed><Warning>fallback</Warning><sessionUrl0>private</sessionUrl0></root>",
                true
            ])
        )?,
        object!({"fields":{"Warning":["fallback"]}})
    );
    Ok(())
}

#[test]
fn manager_selection_and_untrusted_inputs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut p = open(
        &json(
            object!({"manager":{"id":"org.example.viewer","version":"1.0.0","private_data":dir.path(),"bundled_plugins":dir.path()}}),
        )?,
        None,
    )?;
    assert!(call(&mut *p, "server_fields", object!("<root>")).is_err());
    assert!(call(&mut *p, "mode_rate", object!(-1)).is_err());
    assert_eq!(call(&mut *p, "mode_rate", object!(60))?, "60");
    assert!(provider(object!({"extensions":{"server_fields":["SessionURL0"]}})).is_err());
    assert!(provider(object!({"extensions":{"transport":{"channels":[{"offer":"x-test","value":1,"flags":1}]}}})).is_err());
    Ok(())
}

#[test]
fn bound_lifecycle_calls_keep_their_checked_scopes() -> Result<()> {
    let mut p = provider(object!({"extensions":{
        "check_prepare":true,
        "routes":[
            {"operation":"begin","scope":"prepare","path":"controls/start","method":"POST","write":true,"max_reply":256},
            {"operation":"end","scope":"release","path":"controls/stop","method":"POST","write":true,"max_reply":256}
        ]
    }}))?;
    for op in ["prepare", "release"] {
        assert_eq!(call(&mut *p, op, Value::Null)?, Value::Null);
    }
    assert_eq!(
        call(&mut *p, "routes", Value::Null)?,
        object!([["begin", "prepare"], ["end", "release"]])
    );
    let args = object!({"prepare":{"operation":"begin","write":true},"release":{"operation":"end","write":true}});
    let mut wrong = args.clone();
    wrong["release"]["write"] = object!(false);
    assert!(call(&mut *p, "bind", wrong).is_err());
    assert_eq!(call(&mut *p, "check_prepare", Value::Null)?, false);
    assert!(p.call("bind",br#"{"prepare":{},"prepare":{"operation":"begin","write":true},"release":{"operation":"end","write":true}}"#).is_err());
    call(&mut *p, "bind", args.clone())?;
    assert_eq!(call(&mut *p, "check_prepare", Value::Null)?, true);
    assert_eq!(
        call(&mut *p, "share", object!("core.session-hooks"))?["reviews"],
        true
    );
    for op in ["prepare", "release"] {
        let request = call(&mut *p, op, Value::Null)?;
        assert_eq!(request["operation"], args[op]["operation"]);
        assert_eq!(request["method"], "POST");
    }
    Ok(())
}

#[test]
fn approved_metadata_and_conditional_cancel_use_verified_fields() -> Result<()> {
    let mut p = provider(object!({
        "cancel":{"advertisement":"CanQuit","field":"expectedApp"},
        "app_fields":["Platform"],"artwork_revision":"ArtVersion",
        "extensions":{
            "parameters":[{"on":"applist","field":"location"},{"on":"launch","field":"monitor"}],
            "server_fields":["Status"],"repeated":["Status"],
            "refresh_millihz":true,"announce":["x-ml-video.quality"]
        }
    }))?;
    let peer = "<root><CanQuit>1</CanQuit><Status>OK</Status><Status>IDLE</Status><Private>hidden</Private></root>";
    let row =
        "<App><Platform>Linux</Platform><ArtVersion>7</ArtVersion><Private>hidden</Private></App>";
    call(
        &mut *p,
        "bind",
        object!({
            "values":{"location":"home","monitor":"head1"},
            "refresh_millihz":59940,"announce":{"x-ml-video.quality":9}
        }),
    )?;
    assert_eq!(call(&mut *p, "mode_rate", object!(60))?, "59.940");
    assert_eq!(
        call(&mut *p, "announce", Value::Null)?,
        object!([["x-ml-video.quality", 9]])
    );
    assert_eq!(call(&mut *p, "list_query", object!(peer))?, "location=home");
    assert_eq!(
        call(&mut *p, "start_query", object!([peer, false]))?,
        "monitor=head1"
    );
    assert_eq!(
        call(&mut *p, "server_fields", object!(peer))?,
        object!({"fields":{"Status":["OK","IDLE"]}})
    );
    assert_eq!(
        call(&mut *p, "public_values", object!([peer, "Status"]))?,
        object!(["OK", "IDLE"])
    );
    assert_eq!(
        call(&mut *p, "public_values", object!([peer, "Private"]))?,
        Value::Null
    );
    assert_eq!(
        call(&mut *p, "details", object!(row))?,
        object!({"fields":{"Platform":["Linux"]},"artworkRevision":"7"})
    );
    assert!(call(&mut *p, "cancel_query", object!(["<root/>", 12])).is_err());
    assert_eq!(
        call(&mut *p, "cancel_query", object!([peer, 12]))?,
        "expectedApp=12"
    );
    Ok(())
}
