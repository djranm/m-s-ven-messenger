package gateway_test

import (
	"bytes"
	"testing"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/guardians"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

const (
	approvalRequired = wirepb.ErrorCode_ERROR_CODE_GUARDIAN_APPROVAL_REQUIRED
	approvalDenied   = wirepb.ErrorCode_ERROR_CODE_GUARDIAN_APPROVAL_DENIED
)

func approvals(t *testing.T, c *tc.Client) []*wirepb.GuardianApproval {
	t.Helper()
	return must(t, c, &wirepb.Frame{Body: &wirepb.Frame_ListGuardianApprovals{ListGuardianApprovals: &wirepb.ListGuardianApprovals{}}}).GetGuardianApprovals().GetApprovals()
}

func decide(t *testing.T, c *tc.Client, id []byte, approve bool) error {
	t.Helper()
	_, err := c.CallOK(t.Context(), &wirepb.Frame{Body: &wirepb.Frame_DecideGuardianApproval{DecideGuardianApproval: &wirepb.DecideGuardianApproval{ApprovalId: id, Approve: approve}}})
	return err
}

func expectCode(t *testing.T, err error, code wirepb.ErrorCode) {
	t.Helper()
	if !tc.IsCode(err, code) {
		t.Fatalf("got %v, want %v", err, code)
	}
}

func TestGuardianBlocksLegacyContactBypasses(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	wardID, ward := e.user("ward")
	peerID, peer := e.user("peer")
	guardID, guard := e.user("guard")
	// A pending request and user invite created before enrollment must not bypass it.
	if err := request(peer, t, "ward@example.org"); err != nil {
		t.Fatal(err)
	}
	inv := createInvite(t, ward).GetCode()
	if err := guardians.Set(ctx, e.app.DB, wardID.AccountID, &guardID.AccountID); err != nil {
		t.Fatal(err)
	}
	respond := func() error {
		_, err := ward.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_RespondContact{RespondContact: &wirepb.RespondContact{AccountId: peerID.AccountID[:], Accept: true}}})
		return err
	}
	expectCode(t, respond(), approvalRequired)
	expectCode(t, request(ward, t, "peer@example.org"), approvalRequired)
	expectCode(t, redeem(t, peer, inv), approvalRequired)
	if got := list(t, ward)[peerID.AccountID]; got != incoming {
		t.Fatalf("approval wait altered existing contact: %v", got)
	}
	pending := approvals(t, guard)
	if len(pending) != 1 || !bytes.Equal(pending[0].ContactAccountId, peerID.AccountID[:]) ||
		!bytes.Equal(pending[0].SupervisedAccountId, wardID.AccountID[:]) || len(pending[0].GroupId) != 0 {
		t.Fatalf("unexpected approval metadata: %v", pending)
	}
	if list := approvals(t, ward); len(list) != 0 {
		t.Fatalf("ward can see approval IDs: %v", list)
	}
	expectCode(t, decide(t, ward, pending[0].Id, true), wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	expectCode(t, decide(t, peer, pending[0].Id, true), wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	if err := decide(t, guard, pending[0].Id, false); err != nil {
		t.Fatal(err)
	}
	// A denial takes precedence over another ward's missing approval.
	if err := guardians.Set(ctx, e.app.DB, peerID.AccountID, &guardID.AccountID); err != nil {
		t.Fatal(err)
	}
	expectCode(t, redeem(t, peer, inv), approvalDenied) // checks the peer's missing approval first
	expectCode(t, respond(), approvalDenied)
	expectCode(t, request(ward, t, "peer@example.org"), approvalDenied)
	expectCode(t, redeem(t, peer, inv), approvalDenied)
	if got := list(t, ward)[peerID.AccountID]; got != incoming {
		t.Fatalf("denial altered existing contact: %v", got)
	}
	if got := approvals(t, guard); len(got) != 1 || !bytes.Equal(got[0].Id, pending[0].Id) ||
		got[0].State != wirepb.GuardianApprovalState_GUARDIAN_APPROVAL_STATE_DENIED {
		t.Fatalf("retry altered the denial: %v", got)
	}
	if err := guardians.Set(ctx, e.app.DB, peerID.AccountID, nil); err != nil {
		t.Fatal(err)
	}
	if err := decide(t, guard, pending[0].Id, true); err != nil {
		t.Fatal(err)
	}
	if err := respond(); err != nil {
		t.Fatal(err)
	}
	if got := list(t, ward)[peerID.AccountID]; got != accepted {
		t.Fatalf("approved contact not accepted: %v", got)
	}
	expectCode(t, decide(t, guard, pending[0].Id, true), wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	must(t, ward, &wirepb.Frame{Body: &wirepb.Frame_RemoveContact{RemoveContact: &wirepb.RemoveContact{AccountId: peerID.AccountID[:]}}})
	expectCode(t, request(ward, t, "peer@example.org"), approvalRequired)
	if got := list(t, ward)[peerID.AccountID]; got != none {
		t.Fatalf("removed contact carried stale approval: %v", got)
	}

	// Old registration path may create a new account, but must not auto-befriend.
	newID, newcomer := e.registerWith("newcomer", inv)
	if got := list(t, newcomer)[wardID.AccountID]; got != none {
		t.Fatalf("register with ward invite bypassed approval: %v", got)
	}
	if got := list(t, ward)[newID.AccountID]; got != none {
		t.Fatalf("register with ward invite created ward contact: %v", got)
	}
	expectCode(t, request(newcomer, t, "ward@example.org"), approvalRequired)
}

func TestGuardianBlocksLegacyGroupAddBypasses(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	wardID, ward := e.user("ward")
	peerID, peer := e.user("peer")
	otherID, other := e.user("other")
	guardID, guard := e.user("guard")
	if err := guardians.Set(ctx, e.app.DB, wardID.AccountID, &guardID.AccountID); err != nil {
		t.Fatal(err)
	}
	gid, otherGID := uuid.NewV7(), uuid.NewV7()
	for _, id := range [][16]byte{gid, otherGID} {
		must(t, peer, &wirepb.Frame{Body: &wirepb.Frame_CreateGroup{CreateGroup: &wirepb.CreateGroup{GroupId: id[:], GroupInfo: []byte("private group info")}}})
	}
	add := func(gid [16]byte, epoch uint64, ids ...[16]byte) *wirepb.Submit {
		s := &wirepb.Submit{GroupId: gid[:], Epoch: epoch, Kind: commit, MlsMessage: []byte("private commit"), Welcome: []byte("private welcome"), Routing: &wirepb.Routing{}}
		for _, id := range ids {
			s.Routing.AddDevices = append(s.Routing.AddDevices, id[:])
		}
		return s
	}
	first := add(gid, 0, wardID.DeviceID)
	_, err := submit(peer, ctx, first)
	expectCode(t, err, approvalRequired)
	// Falsely claiming an external rejoin is not an entry point for non-members.
	ext := &wirepb.Submit{GroupId: gid[:], Epoch: 0, Kind: commit, MlsMessage: []byte("external"), ExternalCommit: true,
		Routing: &wirepb.Routing{AddDevices: [][]byte{wardID.DeviceID[:]}}}
	_, err = submit(ward, ctx, ext)
	expectCode(t, err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	_, err = submit(ward, ctx, &wirepb.Submit{GroupId: gid[:], Kind: app_, MlsMessage: []byte("not a member")})
	expectCode(t, err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	if err := ward.ExpectNoEvent(30 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	pending := approvals(t, guard)
	if len(pending) != 1 || !bytes.Equal(pending[0].GroupId, gid[:]) ||
		len(pending[0].GroupAccountIds) != 1 || !bytes.Equal(pending[0].GroupAccountIds[0], peerID.AccountID[:]) ||
		len(pending[0].AddedAccountIds) != 1 || !bytes.Equal(pending[0].AddedAccountIds[0], wardID.AccountID[:]) || len(pending[0].ContactAccountId) != 0 {
		t.Fatalf("unexpected group approval metadata: %v", pending)
	}
	if err := decide(t, guard, pending[0].Id, false); err != nil {
		t.Fatal(err)
	}
	// Retrying a denied commit must not admit the ward or advance the group.
	_, err = submit(peer, ctx, first)
	expectCode(t, err, approvalDenied)
	_, err = submit(peer, ctx, first)
	expectCode(t, err, approvalDenied)
	if err := ward.ExpectNoEvent(30 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	if err := decide(t, guard, pending[0].Id, true); err != nil {
		t.Fatal(err)
	}
	_, err = submit(peer, ctx, add(otherGID, 0, wardID.DeviceID))
	expectCode(t, err, approvalRequired)
	_, err = submit(peer, ctx, add(gid, 0, wardID.DeviceID, otherID.DeviceID))
	expectCode(t, err, approvalRequired)
	acc, err := submit(peer, ctx, first)
	if err != nil || acc.GetGroupSeq() != 1 || acc.GetEpoch() != 1 {
		t.Fatalf("approved retry sequence/epoch: %v %v", acc, err)
	}
	checkDelivery(t, next(t, ward), welc, 1, 1, 1, "private welcome")
	// Retrying an accepted operation is idempotent despite consuming the approval.
	if got, err := submit(peer, ctx, first); err != nil || got.GetGroupSeq() != 1 {
		t.Fatalf("approved commit not idempotent: %v %v", got, err)
	}
	// The other member cannot grow a group containing the ward without approval.
	_, err = submit(peer, ctx, add(gid, 1, otherID.DeviceID))
	expectCode(t, err, approvalRequired)
	if err := other.ExpectNoEvent(30 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	// The ward likewise cannot create a group with someone else without approval.
	wardGroup := uuid.NewV7()
	must(t, ward, &wirepb.Frame{Body: &wirepb.Frame_CreateGroup{CreateGroup: &wirepb.CreateGroup{GroupId: wardGroup[:]}}})
	_, err = submit(ward, ctx, add(wardGroup, 0, peerID.DeviceID))
	expectCode(t, err, approvalRequired)

	// Guardianship alone does not grant membership, group info, or ciphertext.
	_, err = submit(guard, ctx, &wirepb.Submit{GroupId: gid[:], Epoch: 1, Kind: app_, MlsMessage: []byte("not a member")})
	expectCode(t, err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	_, err = guard.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_FetchGroupInfo{FetchGroupInfo: &wirepb.FetchGroupInfo{GroupId: gid[:]}}})
	expectCode(t, err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND)
	if err := guard.ExpectNoEvent(30 * time.Millisecond); err != nil {
		t.Fatal(err)
	}

	// An admission is single-use even if the original roster is recreated later.
	_, err = submit(peer, ctx, &wirepb.Submit{GroupId: gid[:], Epoch: 1, Kind: commit, MlsMessage: []byte("remove"),
		Routing: &wirepb.Routing{RemoveDevices: [][]byte{wardID.DeviceID[:]}}})
	if err != nil {
		t.Fatal(err)
	}
	_, err = submit(peer, ctx, add(gid, 2, wardID.DeviceID))
	expectCode(t, err, approvalRequired)
}

func TestGuardianDeletionFailsClosed(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	wardID, ward := e.user("ward")
	_, _ = e.user("peer")
	guardID, guard := e.user("guard")
	if err := guardians.Set(ctx, e.app.DB, wardID.AccountID, &guardID.AccountID); err != nil {
		t.Fatal(err)
	}
	expectCode(t, request(ward, t, "peer@example.org"), approvalRequired)
	pending := approvals(t, guard)
	if len(pending) != 1 {
		t.Fatalf("unexpected approvals: %v", pending)
	}
	if err := decide(t, guard, pending[0].Id, false); err != nil {
		t.Fatal(err)
	}
	expectCode(t, request(ward, t, "peer@example.org"), approvalDenied)
	if err := decide(t, guard, pending[0].Id, true); err != nil {
		t.Fatal(err)
	}
	if _, err := e.app.Accounts.HardDelete(ctx, guardID.AccountID, false); err != nil {
		t.Fatal(err)
	}
	expectCode(t, request(ward, t, "peer@example.org"), approvalRequired)
}
