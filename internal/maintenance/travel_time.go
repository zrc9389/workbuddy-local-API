package maintenance

import (
	"crypto/rand"
	"math/big"
	"time"
)

// TravelSecondAt returns the randomized second-leg claim time after a cat
// arrives. It is shared by scheduler and maintenance so both paths persist the
// same kind of second time point.
func TravelSecondAt(arriveAt, now time.Time) time.Time {
	if arriveAt.IsZero() {
		return time.Time{}
	}
	cstNow := now.In(CSTZone)
	cap := time.Date(cstNow.Year(), cstNow.Month(), cstNow.Day(), 22, 30, 0, 0, CSTZone)
	at := arriveAt.In(CSTZone).Add(randomTravelSecondDelay(15*time.Minute, 150*time.Minute))
	if at.After(cap) {
		return cap
	}
	return at
}

func randomTravelSecondDelay(min, max time.Duration) time.Duration {
	if min < 0 {
		min = 0
	}
	if max < min {
		min, max = max, min
	}
	minSec := int64(min / time.Second)
	maxSec := int64(max / time.Second)
	if maxSec <= minSec {
		return time.Duration(minSec) * time.Second
	}
	return time.Duration(minSec+travelCryptoInt64n(maxSec-minSec+1)) * time.Second
}

func travelCryptoInt64n(n int64) int64 {
	if n <= 0 {
		return 0
	}
	v, err := rand.Int(rand.Reader, big.NewInt(n))
	if err != nil {
		panic("crypto/rand failed: " + err.Error())
	}
	return v.Int64()
}
