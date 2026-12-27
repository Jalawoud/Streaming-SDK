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
    assert_eq!(call(&mut *p, "transport", Value::Null)?["poll_us"], 125);
    let offer = object!({"sdp":"a=x-test:1"});
    let result = call(&mut *p, "negotiate", offer.clone())?;
    assert_eq!(result["flags"], 64);
    assert_eq!(result["messages"][0]["key"], 21776);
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
    let stamp = call(&mut *p, "run_selection", object!([xml, "pc", 42]))?;
    let invocation = object!({"run":stamp,"values":{"hz":"119.88"}});
    call(&mut *p, "bind", invocation.clone())?;
    assert!(call(&mut *p, "bind", object!({"values":{"hz":"1&appid=2"}})).is_err());
    assert_eq!(call(&mut *p, "invocation", Value::Null)?, invocation);
    assert!(call(&mut *p, "select_run", object!([xml, "pc", 43])).is_err());
    call(&mut *p, "select_run", object!([xml, "pc", 42]))?;
    call(&mut *p, "select_app", object!(xml))?;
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
