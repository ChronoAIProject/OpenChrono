# Local Chrono CD

Decide what the user wants to see. A local app process, an exercise of Chrono CD’s API and a rollout into a real local cluster require different evidence. Follow the host’s instructions first. A command launched on this machine may still send a hosted deployment.

## Exercise the API on a disposable target

Use the [rehearsal script](../scripts/rehearse.sh) with a reviewed [Chrono CD checkout](https://github.com/ChronoAIProject/chrono-cd) and its development Compose definition. The script uses POSIX sh, Docker with Compose supporting `!override` and `!reset`, its integrated Buildx builder, curl, awk and jq. It supports a local Unix socket. Resolve the context first. A socket forwarded to another machine is unsuitable.

Set `CD_CHECKOUT` to the trusted development checkout. Inspect the Compose definition, Dockerfiles, seed, effective Docker context and builder. Keep the checkout unchanged during the run. The plan checks the resolved model, including the simulated cluster and database provider, a private MongoDB and dynamic loopback ports. It neither starts services nor submits an app.

Set `skills_dir` to the absolute `skills` directory inside your installed OpenChrono plugin. Keep the working directory at the client repository root.

```sh
rehearsal="$skills_dir/deploy-local/scripts/rehearse.sh"
sh "$rehearsal" --plan "$CD_CHECKOUT"
```

For an explicitly requested local rehearsal, choose a public GHCR image by immutable digest for `PUBLIC_IMAGE`. The provider reads the public registry. Building the development containers may also download dependencies. No hosted token, real identity, private registry or existing deployment is needed. For an offline request, use local artifact checks instead.

```sh
sh "$rehearsal" --run "$CD_CHECKOUT" "$PUBLIC_IMAGE"
```

This runs the upstream development services in a fresh Compose project. It waits for the identity provider and API readiness endpoint, then uses a synthetic personal account and a disposable single-service specification. The control plane must identify the missing app, create generation 1, update the health path at generation 1 and reject another write for generation 1 with `409 stale_generation`. The final read must still identify generation 2 and preserve the route, port and digest. The script reads actual status, then stops its project and removes its temporary volumes and locally named images. Check cleanup on interruption. Keep the private evidence directory outside version control.

Kubernetes and Atlas are simulated. A result of `progressing` with zero pods is possible even after both writes succeed. Report only the control-plane result. To show a user the application, use the project’s local start and acceptance commands, or the real local path below.

## Deploy an application to a real local cluster

Use this path only for a requested rollout with a configured local installation. Read the [provider contract](https://github.com/ChronoAIProject/chrono-cd/blob/main/docs/protocol/api.md) for the installed revision and inspect the project’s release entry point. A hosted service’s “local cluster” is local to the service. Confirm the effective control plane, target cluster, owner scope, project and app independently. Check any external add-ons, image publication, credentials and DNS changes against the requested scope. Do not submit a hosted release to satisfy a local-only request.

1. Obtain the intended artifact from the reviewed revision. Check the immutable digest and provenance for every service. Render locally when possible. Never use the rehearsal’s synthetic manifest or test account as a live deployment.
2. Use the project’s configured local client and scoped identity. Read `GET /api/v1/account` and the app at `/api/v1/projects/{project}/apps/{app}` in the same owner scope. Verify the target identity and permissions. Record the prior generation and a private copy of the known-good release inputs. Stop if ownership, environment or credential routing is uncertain.
3. For a new app require an explicit `404 app_not_found` at the verified destination before a create-only `PUT` with `If-Match: 0`. For an existing app compare the desired digests first. If already present, move to readback. Otherwise issue the smallest supported `PATCH` with `If-Match` set to the generation read. Preserve unrelated fields and bindings. Use the host’s registered release command when it implements this protocol.
4. For a timeout, conflict or uncertain write, read the app and its `/status` again. A failed response can follow a stored change. Do not replay blindly or replace someone else’s generation. Respect the project’s rollout time limit. Report a superseding generation separately.
5. Verify the accepted generation, `phase`, serving route, expected replica counts and the running `pods[].app_container.image_id` for each service against the release artifacts. Read the app again to detect replacement during verification. Exercise a real request through the intended local route. Capture a redacted outcome and any pending service.
6. Recover an authorized failed rollout using the known-good compatible version and a fresh generation check. Recheck running digests and the caller. Preserve user data and secrets. Stop on an incompatible migration or unknown owner.

If the host has no real local Chrono CD installation, identify that gap and show which of artifact generation, rehearsal or local app startup actually succeeded.
